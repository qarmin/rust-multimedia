use super::*;
use crate::decoders::hevc::{picture_set::PictureSet, sequence::Sequence, unit::payload};

fn unusual() -> Settings {
    Settings {
        size: (1920, 1080),
        is_height_known: true,
        alignment: 16,
        chroma_format: 1,
        depth: 10,
        blocks: Blocks {
            tree: 5,
            smallest_coding: 3,
            largest_transform: 5,
            depth_intra: 1,
            hides_signs: true,
            qp_depth: Some(1),
            skips_transforms: false,
        },
        initial_qp: 14,
        tiles: None,
        header: HeaderFields {
            has_offsets: true,
            has_parts: true,
            filters_across: true,
            overrides_deblocking: true,
            has_chroma_offsets: false,
        },
        prediction: Prediction {
            references: StoredReferences::Previous,
            active: [3, 2],
            ..Prediction::USUAL
        },
        samples: Samples {
            has_matrices: true,
            smooths_strongly: false,
            constrains_intra: true,
            chroma_offsets: [2, -3],
            log2_parallel_merge: 4,
            leaves_edges: false,
            filter_offsets: [-2, 5],
        },
        reordered: 2,
        temporal_layers: 3,
    }
}

#[test]
fn sets_say_what_the_settings_do() {
    let settings = unusual();
    let [_, sequence, picture] = settings.sets();
    let sequence = Sequence::parse(&payload(&sequence)).unwrap();
    assert_eq!((sequence.width, sequence.height), (1920, 1088));
    assert_eq!(sequence.shown_size(), (1920, 1080));
    assert_eq!((sequence.depths, sequence.temporal_layers), ([10, 10], 3));
    assert_eq!((sequence.log2_ctb, sequence.log2_smallest_coding), (5, 3));
    assert_eq!((sequence.max_depth_inter, sequence.max_depth_intra), (0, 1));
    assert_eq!(sequence.reference_sets.len(), 1);
    assert_eq!(sequence.reference_sets[0].before[0].distance, -1);
    assert_eq!(sequence.buffering.reordered, 2);
    assert!(sequence.has_temporal_motion && !sequence.has_strong_smoothing);
    assert!(sequence.scaling.is_some());
    let picture = PictureSet::parse(&payload(&picture)).unwrap();
    assert_eq!((picture.default_active, picture.initial_qp), ([3, 2], 14));
    assert_eq!(picture.qp_depth, Some(1));
    assert_eq!((picture.chroma_qp_offsets, picture.log2_parallel_merge), ([2, -3], 4));
    assert_eq!((picture.deblocking.beta, picture.deblocking.tc), (-4, 10));
    assert!(picture.is_intra_constrained && !picture.deblocking.is_disabled);
    assert!(picture.has_wavefronts && picture.overrides_deblocking && picture.hides_signs);
}

#[test]
fn stored_references_are_the_pictures_right_before() {
    for (references, expected) in [
        (StoredReferences::None, &[][..]),
        (StoredReferences::PreviousOrNone, &[&[-1][..], &[]]),
        (
            StoredReferences::UpToFour,
            &[&[-1, -2, -3, -4], &[-1], &[-1, -2], &[-1, -2, -3]],
        ),
    ] {
        let mut settings = unusual();
        settings.prediction.references = references;
        let [_, sequence, _] = settings.sets();
        let sequence = Sequence::parse(&payload(&sequence)).unwrap();
        let distances = |set: &ReferenceSet| -> Vec<i32> {
            assert!(set.after.is_empty() && set.before.iter().all(|reference| reference.is_used));
            set.before.iter().map(|reference| reference.distance).collect()
        };
        let found: Vec<_> = sequence.reference_sets.iter().map(distances).collect();
        assert_eq!(found, expected, "{references:?}");
    }
}

#[test]
fn tiles_are_columns() {
    for (tiles, width, columns, explicit) in [
        (Tiles::Wide(768), 1920, 3, Some(vec![24, 24])),
        (Tiles::Wide(768), 3840, 5, Some(vec![24; 4])),
        (Tiles::Even(4), 1280, 4, None),
    ] {
        let settings = Settings {
            size: (width, 1080),
            tiles: Some(tiles),
            ..unusual()
        };
        let [.., picture] = settings.sets();
        let picture = PictureSet::parse(&payload(&picture)).unwrap();
        let found = picture.tiles.unwrap();
        assert!(!picture.has_wavefronts && found.filters_across);
        assert_eq!((found.columns, found.rows), (columns, 1));
        assert_eq!(found.explicit.map(|(widths, _)| widths), explicit);
    }
    let narrow = Settings {
        size: (640, 480),
        tiles: Some(Tiles::Wide(768)),
        ..unusual()
    };
    let [.., picture] = narrow.sets();
    assert!(PictureSet::parse(&payload(&picture)).unwrap().tiles.is_none());
}

#[test]
fn samples_of_apple_belong_to_its_headers() {
    let mut settings = unusual();
    settings.prediction.order_bits = 11;
    settings.header.filters_across = false;
    settings.samples = Samples::USUAL;
    assert_eq!(settings.with_usual_samples().samples, Samples::USUAL);
    settings.blocks.hides_signs = false;
    let samples = settings.with_usual_samples().samples;
    assert!(samples.has_matrices && !samples.smooths_strongly);
    assert_eq!(samples.chroma_offsets, [0, -12]);
    settings.depth = 8;
    assert_eq!(settings.with_usual_samples().samples.chroma_offsets, [0, 0]);
}
