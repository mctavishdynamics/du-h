#!/bin/sh
# Builds the part of FFmpeg that the web app uses for files that a browser
# does not know: what reads containers and decodes, and nothing that encodes.
# It leaves libav.mjs, libav-core.mjs and libav-core.wasm beside this script,
# where they are kept in the repository, since the build takes minutes and
# needs Docker and the network. The source of each part is fixed by content.
#
#   web/av/build.sh [folder for the work]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=${1:-$(mktemp -d)}

# libav.js 6.11.9.0.2 with FFmpeg 9.0.2.
commit=2baa971a01bdea4545c1c7e4d42855a33d5b8cc2
image=docker.io/emscripten/emsdk:4.0.10@sha256:90b757eb11fa9a0e3ce4d2d9f76d932a56018e4accc37b5a28b2783751e60eb7

mkdir -p "$work"
if [ ! -d "$work/libav.js" ]; then
  git init -q "$work/libav.js"
  git -C "$work/libav.js" fetch -q --depth 1 https://github.com/Yahweasel/libav.js "$commit"
  git -C "$work/libav.js" checkout -q FETCH_HEAD
fi
[ "$(git -C "$work/libav.js" rev-parse HEAD)" = "$commit" ]

parts='["avformat", "avcodec", "avfilter", "swresample", "swscale", "audio-filters"'
for group in "demuxer: avi flv asf mov matroska mpegts mpegps ogg mxf dv rm
    mpegvideo mp3 ac3 eac3 dts truehd aac h264 hevc m4v vc1" \
  "decoder: mpeg4 msmpeg4v1 msmpeg4v2 msmpeg4v3 wmv1 wmv2 wmv3 vc1 mjpeg h263 h263i h263p flv vp6 vp6a vp6f
    mpeg1video mpeg2video dvvideo prores svq1 svq3 cinepak indeo3 indeo4 indeo5 theora vp8 vp9 h264 hevc rv30 rv40
    ac3 eac3 dca truehd mlp mp2 mp3 wmav1 wmav2 wmapro wmalossless aac aac_latm amrnb amrwb cook alac flac opus
    vorbis nellymoser adpcm_ms adpcm_ima_wav adpcm_ima_qt adpcm_swf pcm_u8 pcm_s16le pcm_s16be pcm_s24le pcm_s24be
    pcm_s32le pcm_f32le pcm_alaw pcm_mulaw pcm_dvd pcm_bluray" \
  "parser: ac3 dca h264 hevc mpeg4video mpegvideo vc1 mlp mpegaudio aac aac_latm h263 mjpeg vp8 vp9 opus vorbis flac cook" \
  "filter: scale format yadif settb setsar aresample aformat"; do
  for name in ${group#*:}; do parts="$parts, \"${group%%:*}-$name\""; done
done
parts="$parts]"

tar=$work/libav.js/build/ffmpeg-9.0.2.tar.xz
if [ ! -f "$tar" ]; then
  mkdir -p "$work/libav.js/build"
  curl -fsSL -o "$tar" https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz
fi
echo "8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e  $tar" | sha256sum -c -

(cd "$work/libav.js/configs" && docker run --rm -u "$(id -u):$(id -g)" -v "$PWD:/w" -w /w "$image" \
  node mkconfig.js drive "$parts")
v=$(sed -n 's/^LIBAVJS_VERSION_BASE=//p' "$work/libav.js/Makefile").9.0.2
# Fast rather than small: decoding is the work. Each browser of today has the
# vector instructions.
docker run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp -e EM_CACHE=/tmp/cache -v "$work/libav.js:/w" -w /w "$image" \
  sh -c "cp -r /emsdk/upstream/emscripten/cache /tmp/cache && make -j${JOBS:-8} OPTFLAGS='-O3 -msimd128' \
    dist/libav-$v-drive.mjs dist/libav-$v-drive.wasm.mjs"
cd "$work/libav.js/dist"
cp "libav-$v-drive.mjs" "$here/libav.mjs"
cp "libav-$v-drive.wasm.mjs" "$here/libav-core.mjs"
cp "libav-$v-drive.wasm.wasm" "$here/libav-core.wasm"
chmod 644 "$here"/libav*
ls -l "$here"
