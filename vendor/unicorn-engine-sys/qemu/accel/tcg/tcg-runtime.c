/*
 * Tiny Code Generator for QEMU
 *
 * Copyright (c) 2008 Fabrice Bellard
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in
 * all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
 * THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
 * THE SOFTWARE.
 */
#include "qemu/osdep.h"
#include "qemu/host-utils.h"
#include "cpu.h"
#include "exec/helper-proto.h"
#include "exec/cpu_ldst.h"
#include "exec/exec-all.h"
#include "exec/tb-lookup.h"
#include "tcg/tcg.h"

#include <uc_priv.h>

/* 32-bit helpers */

int32_t HELPER(div_i32)(int32_t arg1, int32_t arg2)
{
    return arg1 / arg2;
}

int32_t HELPER(rem_i32)(int32_t arg1, int32_t arg2)
{
    return arg1 % arg2;
}

uint32_t HELPER(divu_i32)(uint32_t arg1, uint32_t arg2)
{
    return arg1 / arg2;
}

uint32_t HELPER(remu_i32)(uint32_t arg1, uint32_t arg2)
{
    return arg1 % arg2;
}

/* 64-bit helpers */

uint64_t HELPER(shl_i64)(uint64_t arg1, uint64_t arg2)
{
    return arg1 << arg2;
}

uint64_t HELPER(shr_i64)(uint64_t arg1, uint64_t arg2)
{
    return arg1 >> arg2;
}

int64_t HELPER(sar_i64)(int64_t arg1, int64_t arg2)
{
    return arg1 >> arg2;
}

int64_t HELPER(div_i64)(int64_t arg1, int64_t arg2)
{
    return arg1 / arg2;
}

int64_t HELPER(rem_i64)(int64_t arg1, int64_t arg2)
{
    return arg1 % arg2;
}

uint64_t HELPER(divu_i64)(uint64_t arg1, uint64_t arg2)
{
    return arg1 / arg2;
}

uint64_t HELPER(remu_i64)(uint64_t arg1, uint64_t arg2)
{
    return arg1 % arg2;
}

uint64_t HELPER(muluh_i64)(uint64_t arg1, uint64_t arg2)
{
    uint64_t l, h;
    mulu64(&l, &h, arg1, arg2);
    return h;
}

int64_t HELPER(mulsh_i64)(int64_t arg1, int64_t arg2)
{
    uint64_t l, h;
    muls64(&l, &h, arg1, arg2);
    return h;
}

uint32_t HELPER(clz_i32)(uint32_t arg, uint32_t zero_val)
{
    return arg ? clz32(arg) : zero_val;
}

uint32_t HELPER(ctz_i32)(uint32_t arg, uint32_t zero_val)
{
    return arg ? ctz32(arg) : zero_val;
}

uint64_t HELPER(clz_i64)(uint64_t arg, uint64_t zero_val)
{
    return arg ? clz64(arg) : zero_val;
}

uint64_t HELPER(ctz_i64)(uint64_t arg, uint64_t zero_val)
{
    return arg ? ctz64(arg) : zero_val;
}

uint32_t HELPER(clrsb_i32)(uint32_t arg)
{
    return clrsb32(arg);
}

uint64_t HELPER(clrsb_i64)(uint64_t arg)
{
    return clrsb64(arg);
}

uint32_t HELPER(ctpop_i32)(uint32_t arg)
{
    return ctpop32(arg);
}

uint64_t HELPER(ctpop_i64)(uint64_t arg)
{
    return ctpop64(arg);
}

void *HELPER(lookup_tb_ptr)(CPUArchState *env)
{
    CPUState *cpu = env_cpu(env);
    TranslationBlock *tb;
    target_ulong cs_base, pc;
    uint32_t flags;
    struct uc_struct *uc = (struct uc_struct *)cpu->uc;

    tb = tb_lookup__cpu_state(cpu, &pc, &cs_base, &flags, curr_cflags());
    if (tb == NULL) {
        return uc->tcg_ctx->code_gen_epilogue;
    }
    return tb->tc.ptr;
}

void HELPER(exit_atomic)(CPUArchState *env)
{
    cpu_loop_exit_atomic(env_cpu(env), GETPC());
}

static QEMU_NOINLINE void check_exit_request_slow(uc_engine *uc,
                                                 uintptr_t host_pc)
{
    /* Only the outermost uc_emu_start unlocks the JIT for writing. */
    if (uc->nested_level == 1) {
        tb_exec_unlock(uc);
    }
    uc->cpu->tcg_exit_req = 0;

    if (uc->skip_sync_pc_on_exit) {
        uc->skip_sync_pc_on_exit = false;
        cpu_loop_exit(uc->cpu);
    } else {
        cpu_loop_exit_restore(uc->cpu, host_pc);
    }
}

static inline bool block_stop_requested(uc_engine *uc)
{
    /* A PC redirect restarts cpu_exec and clears the CPU-local exit flag.
     * A concurrent timeout can already have set stop_request at that point.
     * Honor that persistent request too: otherwise a code hook can be skipped
     * by helper_uc_tracecode while the intercepted instruction still runs. */
    return cpu_loop_exit_requested(uc->cpu) || uc->stop_request;
}

void HELPER(check_exit_request)(void *p, uint32_t in_delay_slot)
{
    uc_engine *uc = p;
    if (unlikely(block_stop_requested(uc) && !in_delay_slot)) {
        /* Capture the translated caller's PC before entering the slow path. */
        check_exit_request_slow(uc, GETPC());
    }
}

#if defined(TARGET_ARM) && !defined(TARGET_AARCH64)
// Two ways keep parallel source and destination streams from continually
// displacing each other. Store index + 1 so address zero also starts cold.
static inline bool tag_miss(uint32_t *pair, uint32_t index)
{
    uint32_t tag = index + 1;
    if (pair[0] == tag) {
        return false;
    }
    bool miss = pair[1] != tag;
    pair[1] = pair[0];
    pair[0] = tag;
    return miss;
}

// Count min(code replacements, data fills, 16) incrementally. A stream
// in a small loop or a branch-heavy loop with resident data pays no extra.
static inline void record_activity(struct arm_memory_cost *m, unsigned *count,
                                   unsigned other)
{
    if (*count >= 16) {
        return;
    }
    *count += 1;
    if (*count <= other) {
        m->owner->arm_work += m->config.pair_cost;
    }
}

static inline void touch_code(struct arm_memory_cost *m, uint32_t line,
                              uint32_t weight)
{
    // Use only translated work as the clock. Memory charges, host stalls
    // and exits for scheduler ticks must not change the sample boundaries.
    if (m->elapsed >= m->config.window) {
        m->elapsed = 0;
        m->replacements = 0;
        // A whole window without a refill cannot generate mixed work.
        // Leave the tags resident and wake on the next data fill.
        if (!m->fills) {
            m->owner->arm_track_code = false;
            return;
        }
        m->fills = 0;
    }
    m->elapsed += weight;
    uint32_t *pair = &m->code[(2 * line) % ARRAY_SIZE(m->code)];
    bool full = pair[1] != 0;
    if (tag_miss(pair, line) && full) {
        record_activity(m, &m->replacements, m->fills);
    }
}

// Return true only on a switch to an already resident page.
static inline bool touch_page(struct arm_memory_cost *m, uint32_t page)
{
    if (page == m->last_page) {
        return false;
    }
    m->last_page = page;
    if (tag_miss(&m->pages[(2 * page) % ARRAY_SIZE(m->pages)], page)) {
        m->owner->arm_work += m->config.translation;
        return false;
    }
    return true;
}

// A buffered store looks up the line but never
// displaces a resident line or warms a later load on a miss.
static inline bool data_hit(struct arm_memory_cost *m, uint32_t line, bool fill)
{
    if (line == m->last_line) {
        return true;
    }
    // Consecutive writes to an absent line still consume bus bandwidth.
    // Avoid re-scanning the set until a read brings that line in.
    if (!fill && m->last_store_miss == line + 1) {
        m->last_line = UINT32_MAX;
        return false;
    }
    unsigned set = line & (m->config.sets - 1);
    unsigned ways = m->config.ways;
    uint32_t *tags = m->lines + set * ways;
    // Try the previous way for this index first. Always verify its tag:
    // collisions and evictions must not change the replacement order.
    uint8_t *hint = &m->hint[line % ARRAY_SIZE(m->hint)];
    if (tags[*hint] == line + 1) {
        m->last_line = line;
        return true;
    }
    for (unsigned i = 0; i < ways && tags[i]; i++) {
        if (tags[i] == line + 1) {
            *hint = i;
            m->last_line = line;
            return true;
        }
    }
    if (fill) {
        unsigned i = m->victim[set];
        if (m->config.random_replace && tags[ways - 1]) {
            // Deterministic pseudo-random victims once all ways are occupied.
            m->random_state = m->random_state * 1103515245u + 12345u;
            i = ((uint64_t)m->random_state * ways) >> 32;
        } else {
            m->victim[set] = i + 1 == ways ? 0 : i + 1;
        }
        tags[i] = line + 1;
        *hint = i;
        if (m->last_store_miss == line + 1) {
            m->last_store_miss = 0;
        }
        m->last_line = line;
    } else {
        m->last_store_miss = line + 1;
        m->last_line = UINT32_MAX;
    }
    return false;
}

void HELPER(arm_touch_line)(void *p, uint32_t line)
{
    struct arm_memory_cost *m = p;
    uint32_t page = line >> (ARM_COST_PAGE_SHIFT - m->config.line_shift);
    bool switched = touch_page(m, page);
    if (!data_hit(m, line, true)) {
        m->owner->arm_work += m->config.refill;
        if (switched) {
            m->owner->arm_work += m->config.page_switch;
        }
        if (m->config.window) {
            m->owner->arm_track_code = true;
            record_activity(m, &m->fills, m->replacements);
        }
    }
}

// One masked bus word for byte, halfword and word stores. Only successive
// words of one STM can share an aligned 16-byte burst. Keep each guest
// access in place so a fault stops the transfer at the correct word.
static inline void buffered_word(struct arm_memory_cost *m, uint32_t addr,
                                 bool continuation)
{
    touch_page(m, addr >> ARM_COST_PAGE_SHIFT);
    if (data_hit(m, addr >> m->config.line_shift, false)) {
        return;
    }
    unsigned slots = m->config.write_slots;
    unsigned next = m->next_write;
    unsigned tail = next ? next - 1 : slots - 1;
    uint64_t *now = &m->owner->arm_work;
    if (continuation && (addr & ((1u << ARM_COST_BURST_SHIFT) - 4))) {
        m->drain[tail] += m->config.word_cost;
        return;
    }
    // Drain in parallel with guest work. Only a full queue stalls the core.
    *now = MAX(*now, m->drain[next]);
    m->drain[next] = MAX(*now, m->drain[tail]) + m->config.word_cost;
    m->next_write = next + 1 == slots ? 0 : next + 1;
}

void HELPER(arm_store)(void *p, uint32_t addr, uint32_t words)
{
    // Zero denotes a continuation of the current STM. A doubleword can
    // span two bursts or lines even when naturally word-aligned.
    buffered_word(p, addr, words == 0);
    if (words == 2 && addr <= UINT32_MAX - 4) {
        buffered_word(p, addr + 4, true);
    }
}

void HELPER(arm_account_work)(void *p, uint32_t weight, uint32_t line)
{
    uc_engine *uc = p;
    if (unlikely(block_stop_requested(uc))) {
        check_exit_request_slow(uc, GETPC());
    }
    // Yield before charging the next block. On resume it is entered once.
    if (uc->arm_slice_budget &&
        uc->arm_work - uc->arm_slice_start >= uc->arm_slice_budget) {
        uc->stop_request = true;
        cpu_exit(uc->cpu);
        check_exit_request_slow(uc, GETPC());
    }
    uc->arm_work += weight;
    if (uc->arm_track_code) {
        touch_code(uc->arm_memory, line, weight);
    }
}
#endif
