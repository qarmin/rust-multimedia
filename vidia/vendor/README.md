# Vendored code

Compiled as a module of the AV1 decoder (`src/decoders/av1/mod.rs`). The licence is in `LICENSE_THIRD_PARTY`. The code came to the repository unchanged in `vendor/rav1d` and was changed in later commits: `git log --follow` of a file shows them. To upgrade, import the old and the new version and merge the difference.

## rav1d

Copied from `vendor/rav1d` of imagia, which vendors the commit named in `VENDORED_FROM` with `scripts/vendor_rav1d.sh` and the patches described in its `patches/rav1d/README.md` (no assembly, no C interface, AVX2 kernels in `src/decoders/av1/simd/`).

- The features `bitdepth_8` and `bitdepth_16` are resolved to on, `asm` to off.
- `src/decoders/av1/mod.rs` sets `strict_std_compliance`, which makes the decoder check the padding at the end of every tile.
- `itx_1d.rs` is generic over `Lane`, so the same code transforms one column or, with AVX2, eight (`src/decoders/av1/simd/itx_avx2.rs`).
- `with_avx2!` (`src/decoders/av1/simd/mod.rs`) splits functions of `mc.rs`, `cdef.rs` and `loopfilter.rs` into a dispatcher and a body `..._lanes` that is compiled twice.
- `msac.rs` reads symbols with SSE2 (`src/decoders/av1/simd/msac_sse2.rs`), on other processors with loops of a fixed length, and refills eight bytes at once.
- `loop_filter` in `loopfilter.rs` filters the four samples along an edge at once.
- Functions behind pointers are `extern "C-unwind"`, so that a panic in them reaches `Guarded` instead of ending the process. A panic in a worker thread is caught in `rav1d_worker_task`, and `TaskThreadData::wait` passes it on to the thread that waits for the picture.
- `cdef.rs` and `cdef_apply.rs` are rewritten: `CdefRows` copies a whole row of blocks with its surroundings before the filter, instead of a copy of the surroundings for each block, the filter writes straight into the picture, and there are no functions behind pointers.
- Sizes of frames may pass the maximums of the sequence header up to the next whole block (`obu.rs`), as SVT-AV1 writes them with superres. A frame beyond that is `InvalidArgument` and not `OutOfRange`, which would name a damaged file an unsupported one.
- `Rav1dContext::stop` is the flag of `vidia_decode_common::interrupt`, asked by all threads once for every superblock or task.
- One picture is decoded at a time (`max_frame_delay` 1), also on several threads. With several, damaged streams lost frames before the damage, named other packets and sometimes never ended.
- With `Rav1dSettings::has_samples` off (`VideoDecoder::only_check`) all syntax is read, also in the pass that otherwise reconstructs at once, but nothing is predicted, transformed or filtered (`read_coef_blocks` and the `rav1d_filter_sbrow_*` functions of `recon.rs`).
- The parsers of headers in `obu.rs` are open to `src/decoders/av1/planner.rs`, which tells hardware what to decode; `parse_frame_hdr` takes `strict_std_compliance` instead of the whole context. `dequant_tables.rs` is open to `step_of_ac` in `src/decoders/av1/mod.rs`, which hardware encoding needs.
- `Rav1dError` names the part of a stream that is damaged (`error.rs`, `parse_obus` in `obu.rs`, the check of references in `decode.rs`); `InvalidArgument` is left for tiles.
- `Picture::render_size` in `rust_api.rs` hands out the size for rendering.
- `decode_coefs` in `recon.rs` is compiled twice as well. `Rav1dPictureDataComponentInner` is `Send` and `Sync`, so that `src/decoders/av1/mod.rs` can keep pictures until somebody asks for their samples.
- `disjoint_mut.rs` captures no backtrace for the borrows it tracks in builds with debug assertions, as in imagia (`0013-no-backtrace-of-borrows.patch`).
