// A minimal C interface to Signalsmith Stretch, for Mixey's voice changer.
//
// Mono only: the voice changer runs on the mic. Every function is noexcept and catches
// exceptions, because unwinding across the C boundary into Rust is undefined behaviour.

#include "signalsmith-stretch/signalsmith-stretch.h"

#include <new>

struct mixey_stretch {
    signalsmith::stretch::SignalsmithStretch<float> instance;
};

extern "C" {

mixey_stretch *mixey_stretch_new(int block_samples, int interval_samples) noexcept {
    try {
        auto *s = new mixey_stretch();
        s->instance.configure(1, block_samples, interval_samples);
        return s;
    } catch (...) {
        return nullptr;
    }
}

void mixey_stretch_free(mixey_stretch *s) noexcept {
    delete s;
}

void mixey_stretch_reset(mixey_stretch *s) noexcept {
    try {
        s->instance.reset();
    } catch (...) {
    }
}

int mixey_stretch_latency(const mixey_stretch *s) noexcept {
    return s->instance.inputLatency() + s->instance.outputLatency();
}

void mixey_stretch_set_transpose_semitones(mixey_stretch *s, float semitones,
                                           float tonality_limit) noexcept {
    s->instance.setTransposeSemitones(semitones, tonality_limit);
}

void mixey_stretch_set_formant_semitones(mixey_stretch *s, float semitones,
                                         int compensate_pitch) noexcept {
    s->instance.setFormantSemitones(semitones, compensate_pitch != 0);
}

// Same number of samples in and out: pitch changes, duration does not.
void mixey_stretch_process(mixey_stretch *s, const float *input, float *output,
                           int samples) noexcept {
    try {
        const float *inputs[1] = {input};
        float *outputs[1] = {output};
        s->instance.process(inputs, samples, outputs, samples);
    } catch (...) {
        for (int i = 0; i < samples; ++i) {
            output[i] = 0.0f;
        }
    }
}

} // extern "C"
