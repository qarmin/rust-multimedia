# Comparisons

Only what the library has now is counted for aldio; what is planned is in [TODO.md](TODO.md). The columns of the others follow their documentation and lists of features, their code was not read.

### Symphonia 0.6.1

| | aldio | Symphonia |
|---|---|---|
| license | MIT, tables of Opus and Musepack BSD-3-Clause | MPL-2.0 |
| containers | WAV, RIFX, RF64, Wave64, AIFF, ADX, bare FLAC, MPEG audio, ADTS, bare AC-3 and E-AC-3, SBC, Ogg, MP4 and MOV, CAF, Matroska and WebM, FLV, MPEG-TS, WavPack, Monkey's Audio (from version 3.93 on), Musepack (versions 7 and 8); TTA, Speex in Ogg and WMA (ASF) (partial: length, structure and tags, not the sound) | WAV, AIFF, CAF, Ogg, Matroska and WebM, MP4, bare FLAC, ADTS and MPEG audio |
| codecs | PCM, A-law, mu-law, ADPCM (Microsoft, IMA in WAV and QuickTime, CRI ADX, G.722, G.726), DFPWM, SBC, Nellymoser, Musepack (versions 7 and 8), FLAC, ALAC, WavPack (without DSD and correction files), Monkey's Audio, MPEG audio layers I to III, AAC-LC, HE-AAC v1 and v2, AC-3 and E-AC-3 (without enhanced coupling), Vorbis, Opus | PCM, ADPCM, FLAC, ALAC, Vorbis, AAC-LC, MPEG audio layers I to III |
| writing | WAV and RF64 with PCM | no |
| tags | reading and writing: ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, WMA, CAF, Matroska | reading: ID3v1, ID3v2, APEv2, Vorbis Comment, tags of the containers |
| damaged sound | replaced by silence of the same length, with offset and time | an error for each packet, the application goes on |
| check of a file: verdict, places of all damage, MD5 of FLAC | yes | no |
| repair of damaged files | WAV and its relatives, AIFF, ADX, FLAC, MPEG audio, AAC in ADTS, AC-3 and E-AC-3, SBC, Ogg with one stream of Vorbis, FLAC or Opus; MP4 and CAF with damaged sound, missing bytes or without tables (not PCM without a description); Matroska with damaged sound, missing bytes, damaged elements or without its start (not Vorbis, PCM and ALAC), also next to video; FLV and MPEG-TS, also next to video; WavPack; Monkey's Audio | no |
| cutting out a part without encoding, with its exact ends | the same containers as repair, except FLV, MPEG-TS and WAV with frames of other codecs | no |
| hashes of the coded and of the decoded sound | yes | no |
| fingerprints and similar files | yes | no |
| loudness, true peak, clipping, silence | yes | no |
| speed | see [results/SPEED.md](results/SPEED.md): faster for every codec that both have, on a processor with AVX2 | - |
| hostile files | limits, cancelling, progress | limits |

### lofty 0.26.0 (tags)

| | aldio | lofty |
|---|---|---|
| license | MIT, tables of Opus and Musepack BSD-3-Clause | MIT OR Apache-2.0 |
| tags | reading and writing of ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, WMA, CAF, Matroska; of AIFF only ID3v2 | reading and writing of ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, AIFF |
| decoding | yes | no |

### rusty-chromaprint 0.3.0 (fingerprints)

| | aldio | rusty-chromaprint |
|---|---|---|
| license | MIT, tables of Opus and Musepack BSD-3-Clause | MIT |
| algorithms | the default one of Chromaprint (2) | all of Chromaprint (1 to 5) |
| comparison of two files | parts with times and similarity | the same |
| short text of AcoustID | reading and writing | writing |
| index for many files | yes | no |
| decoding | yes | no |
