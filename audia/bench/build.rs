//! Builds the small program part in C that drives the libraries of ffmpeg, only with the feature `ffmpeg`.

fn main() {
    println!("cargo:rerun-if-changed=src/ffmpeg.c");
    #[cfg(feature = "ffmpeg")]
    {
        cc::Build::new().file("src/ffmpeg.c").compile("audia_bench_ffmpeg");
        for library in ["avformat", "avcodec", "avutil"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
}
