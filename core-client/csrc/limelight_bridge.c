// Small C trampoline for moonlight-common-c variadic log messages (ConnListenerLogMessage)
// so stable Rust code can receive formatted log lines without unstable c_variadic.

#include <stdarg.h>
#include <stdio.h>
#include "Limelight.h"

typedef void (*PrismDeskLogSinkFn)(const char* message);

static PrismDeskLogSinkFn g_log_sink = NULL;

void prismdesk_set_ml_log_sink(PrismDeskLogSinkFn sink) {
    g_log_sink = sink;
}

void prismdesk_ml_log_trampoline(const char* format, ...) {
    if (!format || !g_log_sink) {
        return;
    }

    char buffer[1024];
    va_list args;
    va_start(args, format);
    vsnprintf(buffer, sizeof(buffer), format, args);
    va_end(args);

    buffer[sizeof(buffer) - 1] = '\0';
    g_log_sink(buffer);
}

ConnListenerLogMessage prismdesk_get_ml_log_callback(void) {
    return prismdesk_ml_log_trampoline;
}
