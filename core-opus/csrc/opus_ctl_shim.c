#include "opus.h"

int prismdesk_opus_encoder_set_bitrate(OpusEncoder *st, opus_int32 bitrate_bps) {
    return opus_encoder_ctl(st, OPUS_SET_BITRATE(bitrate_bps));
}

int prismdesk_opus_encoder_set_complexity(OpusEncoder *st, opus_int32 complexity) {
    return opus_encoder_ctl(st, OPUS_SET_COMPLEXITY(complexity));
}

int prismdesk_opus_encoder_set_signal(OpusEncoder *st, opus_int32 signal) {
    return opus_encoder_ctl(st, OPUS_SET_SIGNAL(signal));
}
