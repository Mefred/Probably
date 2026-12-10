/*
 * Trusted runtime support for Probably native executables.
 *
 * This file is embedded in the compiler as a string; it is never derived from
 * user input.  All values cross the generated-code boundary as i64 or f64.
 * Arrays have an 8-byte length followed by 8-byte slots.
 */

#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    int64_t len;
    int64_t data[];
} ProbArray;

#define PROB_MAX_CALL_DEPTH 64

static int64_t prob_call_depth = 0;

static void prob_fail(const char *message) {
    fflush(stdout);
    fprintf(stderr, "probably: runtime error: %s\n", message);
    fflush(stderr);
    exit(1);
}

void prob_enter(void) {
    if (++prob_call_depth > PROB_MAX_CALL_DEPTH) {
        prob_fail("call depth limit exceeded");
    }
}

void prob_leave(void) {
    if (prob_call_depth > 0) {
        --prob_call_depth;
    }
}

void *prob_array_new(int64_t len) {
    if (len < 0) {
        prob_fail("negative array length");
    }
    if ((uint64_t)len > (uint64_t)(SIZE_MAX - 8) / 8) {
        prob_fail("array is too large");
    }
    size_t bytes = sizeof(int64_t) + (size_t)len * sizeof(int64_t);
    ProbArray *array = (ProbArray *)calloc(1, bytes);
    if (array == NULL) {
        prob_fail("out of memory");
    }
    array->len = len;
    return array;
}

void prob_bounds(int64_t index, int64_t len) {
    if (index < 0 || index >= len) {
        char message[128];
        snprintf(message, sizeof message,
                 "array index %lld out of bounds for length %lld",
                 (long long)index, (long long)len);
        prob_fail(message);
    }
}

void prob_div_zero(void) {
    prob_fail("division by zero");
}

char *prob_str_concat(const char *a, const char *b) {
    size_t na = strlen(a);
    size_t nb = strlen(b);
    if (na > SIZE_MAX - nb - 1) {
        prob_fail("string is too large");
    }
    char *out = (char *)malloc(na + nb + 1);
    if (out == NULL) {
        prob_fail("out of memory");
    }
    memcpy(out, a, na);
    memcpy(out + na, b, nb + 1);
    return out;
}

int64_t prob_str_len(const char *s) {
    return (int64_t)strlen(s);
}

int64_t prob_str_cmp(const char *a, const char *b) {
    int cmp = strcmp(a, b);
    return cmp < 0 ? -1 : (cmp > 0 ? 1 : 0);
}

double prob_frem(double a, double b) {
    return fmod(a, b);
}

/* ------------------------------------------------------------------ printing */

static int prob_bits_equal_d(double a, double b) {
    uint64_t x;
    uint64_t y;
    memcpy(&x, &a, sizeof x);
    memcpy(&y, &b, sizeof y);
    return x == y;
}

static int prob_bits_equal_f(float a, float b) {
    uint32_t x;
    uint32_t y;
    memcpy(&x, &a, sizeof x);
    memcpy(&y, &b, sizeof y);
    return x == y;
}

/*
 * Turn a `%g` rendering such as `1.25e+30` into the plain decimal form used by
 * Rust's `Display`: no exponent, shortest round-tripping digits.
 */
static void prob_expand_plain(const char *g, char *out, size_t out_size) {
    const char *s = g;
    int negative = 0;
    if (*s == '-') {
        negative = 1;
        ++s;
    }
    if (strcmp(s, "inf") == 0) {
        snprintf(out, out_size, "%sinf", negative ? "-" : "");
        return;
    }
    if (strcmp(s, "nan") == 0 || strcmp(s, "NaN") == 0) {
        snprintf(out, out_size, "NaN");
        return;
    }

    char digits[64];
    size_t nd = 0;
    long point = 0;
    int after_dot = 0;
    const char *p = s;
    for (; *p != '\0' && *p != 'e' && *p != 'E'; ++p) {
        if (*p == '.') {
            after_dot = 1;
            point = (long)nd;
        } else if (*p >= '0' && *p <= '9') {
            if (nd + 1 < sizeof digits) {
                digits[nd++] = *p;
            }
        }
    }
    if (!after_dot) {
        point = (long)nd;
    }
    long exponent = 0;
    if (*p == 'e' || *p == 'E') {
        exponent = strtol(p + 1, NULL, 10);
    }
    point += exponent;

    size_t lead = 0;
    while (lead + 1 < nd && digits[lead] == '0') {
        ++lead;
    }
    if (lead > 0) {
        memmove(digits, digits + lead, nd - lead);
        nd -= lead;
        point -= (long)lead;
    }
    while (nd > 1 && digits[nd - 1] == '0') {
        --nd;
    }

    char plain[512];
    size_t o = 0;
    if (negative) {
        plain[o++] = '-';
    }
    if (point <= 0) {
        plain[o++] = '0';
        plain[o++] = '.';
        for (long i = 0; i < -point && o + 2 < sizeof plain; ++i) {
            plain[o++] = '0';
        }
        for (size_t i = 0; i < nd && o + 1 < sizeof plain; ++i) {
            plain[o++] = digits[i];
        }
    } else if ((size_t)point >= nd) {
        for (size_t i = 0; i < nd && o + 1 < sizeof plain; ++i) {
            plain[o++] = digits[i];
        }
        for (size_t i = nd; i < (size_t)point && o + 1 < sizeof plain; ++i) {
            plain[o++] = '0';
        }
    } else {
        for (long i = 0; i < point && o + 1 < sizeof plain; ++i) {
            plain[o++] = digits[i];
        }
        plain[o++] = '.';
        for (size_t i = (size_t)point; i < nd && o + 1 < sizeof plain; ++i) {
            plain[o++] = digits[i];
        }
    }
    plain[o] = '\0';
    snprintf(out, out_size, "%s", plain);
}

static void prob_shortest(double value, int is_float, char *out, size_t out_size) {
    char buffer[64];
    int max_precision = is_float ? 9 : 17;
    for (int precision = 1; precision <= max_precision; ++precision) {
        snprintf(buffer, sizeof buffer, "%.*g", precision, value);
        if (is_float) {
            float parsed = strtof(buffer, NULL);
            if (prob_bits_equal_f(parsed, (float)value)) {
                break;
            }
        } else {
            double parsed = strtod(buffer, NULL);
            if (prob_bits_equal_d(parsed, value)) {
                break;
            }
        }
    }
    prob_expand_plain(buffer, out, out_size);
}

void prob_print_unit(void) {
    fputs("()\n", stdout);
}

void prob_print_bool(int64_t value) {
    fputs(value ? "true\n" : "false\n", stdout);
}

void prob_print_i64(int64_t value) {
    printf("%lld\n", (long long)value);
}

void prob_print_u64(int64_t value) {
    printf("%llu\n", (unsigned long long)value);
}

void prob_print_str(const char *value) {
    fputs(value, stdout);
    fputc('\n', stdout);
}

void prob_print_f64_no_newline(double value);
void prob_print_f32_no_newline(double value);

void prob_print_f64(double value) {
    prob_print_f64_no_newline(value);
    fputc('\n', stdout);
}

void prob_print_f32(double value) {
    prob_print_f32_no_newline(value);
    fputc('\n', stdout);
}

void prob_print_f64_no_newline(double value) {
    char text[512];
    prob_shortest(value, 0, text, sizeof text);
    fputs(text, stdout);
}

void prob_print_f32_no_newline(double value) {
    char text[512];
    prob_shortest(value, 1, text, sizeof text);
    fputs(text, stdout);
}

static double prob_slot_double(int64_t slot) {
    double value;
    memcpy(&value, &slot, sizeof value);
    return value;
}

void prob_print_array(void *pointer, int64_t kind) {
    ProbArray *array = (ProbArray *)pointer;
    fputc('[', stdout);
    for (int64_t i = 0; i < array->len; ++i) {
        int64_t slot = array->data[i];
        if (i > 0) {
            fputs(", ", stdout);
        }
        switch (kind) {
        case 1:
            printf("%llu", (unsigned long long)slot);
            break;
        case 2:
            prob_print_f64_no_newline(prob_slot_double(slot));
            break;
        case 3:
            prob_print_f32_no_newline(prob_slot_double(slot));
            break;
        case 4:
            fputs(slot ? "true" : "false", stdout);
            break;
        case 5:
            fputs((const char *)(intptr_t)slot, stdout);
            break;
        case 6:
            fputs("()", stdout);
            break;
        default:
            printf("%lld", (long long)slot);
            break;
        }
    }
    fputs("]\n", stdout);
}
