/* Decodes all sound of a file in memory with the libraries of ffmpeg, as a black box for comparisons. */
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <string.h>

enum { IO_BUFFER = 1 << 16 };

struct memory {
    const uint8_t *data;
    int64_t size;
    int64_t position;
};

static int read_some(void *opaque, uint8_t *out, int count) {
    struct memory *memory = opaque;
    int64_t left = memory->size - memory->position;
    if (left <= 0)
        return AVERROR_EOF;
    if (count > left)
        count = (int)left;
    memcpy(out, memory->data + memory->position, count);
    memory->position += count;
    return count;
}

static int64_t seek(void *opaque, int64_t offset, int whence) {
    struct memory *memory = opaque;
    if (whence & AVSEEK_SIZE)
        return memory->size;
    switch (whence & ~AVSEEK_FORCE) {
    case SEEK_SET: memory->position = offset; break;
    case SEEK_CUR: memory->position += offset; break;
    default: memory->position = memory->size + offset;
    }
    return memory->position;
}

/* Returns the decoded samples of one channel, or a negative number. */
int64_t decode_with_ffmpeg(const uint8_t *data, int64_t size, int *rate, int *channels) {
    struct memory memory = {data, size, 0};
    av_log_set_level(AV_LOG_QUIET);
    AVFormatContext *format = avformat_alloc_context();
    AVIOContext *io = avio_alloc_context(av_malloc(IO_BUFFER), IO_BUFFER, 0, &memory, read_some, NULL, seek);
    AVCodecContext *context = NULL;
    AVPacket *packet = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    const AVCodec *codec = NULL;
    int64_t total = -1;
    format->pb = io;
    if (avformat_open_input(&format, NULL, NULL, NULL) < 0)
        goto end;
    avformat_find_stream_info(format, NULL);
    int stream = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, &codec, 0);
    if (stream < 0)
        goto end;
    context = avcodec_alloc_context3(codec);
    avcodec_parameters_to_context(context, format->streams[stream]->codecpar);
    context->thread_count = 1;
    context->pkt_timebase = format->streams[stream]->time_base;
    if (avcodec_open2(context, codec, NULL) < 0)
        goto end;
    total = 0;
    for (int is_done = 0; !is_done;) {
        is_done = av_read_frame(format, packet) < 0;
        if (is_done || packet->stream_index == stream)
            avcodec_send_packet(context, is_done ? NULL : packet);
        av_packet_unref(packet);
        while (avcodec_receive_frame(context, frame) >= 0)
            total += frame->nb_samples;
    }
    *rate = context->sample_rate;
    *channels = context->ch_layout.nb_channels;
end:
    av_packet_free(&packet);
    av_frame_free(&frame);
    avcodec_free_context(&context);
    avformat_close_input(&format);
    av_freep(&io->buffer);
    avio_context_free(&io);
    return total;
}
