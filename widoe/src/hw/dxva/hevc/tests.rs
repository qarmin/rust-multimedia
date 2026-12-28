use super::*;
use crate::hw::jobs::hevc::job;

fn find(number: u32) -> Option<u8> {
    (number < 10).then_some(number as u8 + 10)
}

#[test]
fn parameters_of_a_picture() {
    let parameters = picture_parameters(&job(), &find, 3).unwrap();
    assert_eq!(
        (
            parameters.width_in_smallest_blocks,
            parameters.height_in_smallest_blocks
        ),
        (240, 135)
    );
    assert_eq!(parameters.format, 1 | 2 << 3 | 2 << 6 | 4 << 9);
    assert_eq!((parameters.current, parameters.report), (13, 3));
    assert_eq!(
        parameters.tools,
        1 << 1 | 1 << 2 | 1 << 18 | 1 << 19 | 1 << 25 | 1 << 26
    );
    assert_eq!(parameters.settings, 1 << 2 | 1 << 3 | 1 << 5 | 1 << 7 | 1 << 11);
    assert_eq!((parameters.tile_columns_minus_1, parameters.tile_rows_minus_1), (1, 0));
    assert_eq!(parameters.column_widths_minus_1[..2], [14, 14]);
    assert_eq!(parameters.chroma_offsets, [6, -6]);
    assert_eq!(parameters.reference_bits, 11);

    assert_eq!(parameters.references[..3], [11, 12, 0xFF]);
    assert_eq!(
        (parameters.order, parameters.orders[..3].to_vec()),
        (12, vec![16, 8, 0])
    );
    assert_eq!(parameters.sets.map(|set| set[0]), [1, 0, 0xFF]);
}

#[test]
fn what_the_structure_cannot_hold_is_refused() {
    let mut lost = job();
    lost.references[0].surface = 50;
    assert!(picture_parameters(&lost, &find, 1).is_err());
    let mut many = job();
    many.before = vec![0; 9];
    assert!(picture_parameters(&many, &find, 1).is_err());
}

#[test]
fn matrices_are_only_sent_when_they_are_in_use() {
    let submission = Hevc::describe(&job(), &find, 1).unwrap();
    assert!(submission.matrices.is_none());
    assert_eq!((submission.parameters.len(), submission.slices.len()), (232, 10));
}
