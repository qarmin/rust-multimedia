# Comparisons

Only what the library has now is counted for audia; what is planned is in [TODO.md](TODO.md). The columns of the others follow their documentation and lists of features, their code was not read.

### Symphonia 0.6.1

| | audia | Symphonia |
|---|---|---|
| license | MIT, tables of Opus, Speex, Musepack and Monkey's Audio BSD-3-Clause | MPL-2.0 |
| containers | WAV (also with AC-3, E-AC-3, MPEG audio or AAC packed for a digital output), RIFX, RF64, Wave64, AIFF, ADX, AU, bare GSM 06.10, DSF and DSDIFF, bare FLAC, MPEG audio, ADTS, bare AC-3 and E-AC-3, SBC (also mSBC with the headers of Bluetooth), TrueHD and MLP, Ogg, MP4 and MOV, CAF, Matroska and WebM, FLV, AVI, MPEG-TS, MPEG program streams (also of DVD-Audio, with MLP and with PCM of up to two channels), WavPack, Monkey's Audio (from version 3.93 on), Musepack (versions 7 and 8); TTA, WMA (ASF) and DTS, bare or in a container (partial: length, structure and tags, not the sound) | WAV, AIFF, CAF, Ogg, Matroska and WebM, MP4, bare FLAC, ADTS and MPEG audio |
| codecs | PCM, A-law, mu-law, ADPCM (Microsoft, IMA in WAV with 2 to 5 bits and QuickTime, CRI ADX, G.722, G.726, Yamaha, Creative, Dialogic, Flash), DFPWM, DSD (without DST), SBC and mSBC, GSM 06.10, Nellymoser, Musepack (versions 7 and 8), FLAC, ALAC, WavPack (without DSD and correction files), Monkey's Audio, MPEG audio layers I to III, AAC-LC and Main, HE-AAC v1 and v2, AC-3 and E-AC-3 (without enhanced coupling), TrueHD (without objects) and MLP, Vorbis, Opus, Speex | PCM, ADPCM, FLAC, ALAC, Vorbis, AAC-LC, MPEG audio layers I to III |
| writing | WAV and RF64 with PCM | no |
| tags | reading and writing: ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, AIFF, WMA, CAF, FLV, Matroska; names of Picard for more than forty other fields in all of them; gains in the header of Musepack; the summary list of Wave64; `bext` and `iXML` in WAV and Wave64 (new ones only when asked for) | reading: ID3v1, ID3v2, APEv2, Vorbis Comment, tags of the containers |
| input that only goes forward | WAV, AU, FLAC, MPEG audio, AAC in ADTS, AC-3, Ogg | not compared |
| mixing down and another sample rate | yes | not compared |
| sound that goes on through short gaps | yes, for all codecs, when asked for | not compared |
| damaged sound | replaced by silence of the same length, with offset and time | an error for each packet, the application goes on |
| check of a file: verdict, places of all damage, MD5 of FLAC and Monkey's Audio | yes | no |
| repair of damaged files | WAV and its relatives, AIFF, ADX, AU, GSM 06.10, DSF, DSDIFF, FLAC, MPEG audio, AAC in ADTS, AC-3 and E-AC-3, SBC, TrueHD and MLP, Ogg with one stream of Vorbis, FLAC, Opus or Speex; MP4 and CAF with damaged sound, missing bytes or without tables (not PCM without a description); Matroska with damaged sound, missing bytes, damaged elements or without its start (not Vorbis, PCM and ALAC), also next to video; FLV and MPEG-TS, also next to video; MPEG program streams, next to video only damaged frames and broken packets; AVI with broken chunks, a wrong or missing index and wrong sizes, also next to video; WavPack; Monkey's Audio; Musepack; TTA and bare DTS (damaged frames are left out, not silenced) | no |
| cutting out a part without encoding, with its exact ends | the same containers as repair; Musepack 7 only from the start of a frame | no |
| an album in one file taken apart into its songs, with their tags | yes | no |
| hashes of the coded and of the decoded sound | yes | no |
| fingerprints and similar files | yes | no |
| loudness and ReplayGain of files and albums, true peak, DC offset, clipping, silence | yes | no |
| speed | see [results/SPEED.md](results/SPEED.md): faster for every codec that both have, on a processor with AVX2 | - |
| hostile files | limits, cancelling, progress | limits |

### lofty 0.26.0 (tags)

| | audia | lofty |
|---|---|---|
| license | MIT, tables of Opus, Speex, Musepack and Monkey's Audio BSD-3-Clause | MIT OR Apache-2.0 |
| tags | reading and writing of ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, AIFF, WMA, CAF, FLV, Matroska | reading and writing of ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, AIFF, Lyrics3, text of DSDIFF |
| chapters | reading and writing in ID3v2, Vorbis Comment, MP4 (box of Nero and track of text), Matroska and WMA (marks), reading of cue sheets in tags, writing in APE tags and changing those in Vorbis Comment, reading and writing of the text of `.cue` files | frames of ID3v2 (`CHAP`, `CTOC`) |
| decoding | yes | no |

### rusty-chromaprint 0.3.0 (fingerprints)

| | audia | rusty-chromaprint |
|---|---|---|
| license | MIT, tables of Opus, Speex, Musepack and Monkey's Audio BSD-3-Clause | MIT |
| algorithms | the default one of Chromaprint (2) | all of Chromaprint (1 to 5) |
| comparison of two files | parts with times and similarity | the same |
| verdict about two files | same, contained, overlap or different | no |
| the same silence in two files | ignored | counts as a common part |
| short text of AcoustID | reading and writing | writing |
| index for many files | yes | no |
| decoding | yes | no |
