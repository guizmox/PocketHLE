/* Standalone ARM dynamic TB-key regression test. Build like
 * unicorn-optimizations.c. Exercise the same PC after changing CPU state. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <unicorn/unicorn.h>
#include <unicorn/arm.h>
#include "../../vendor/unicorn-engine-sys/qemu/accel/tcg/win32-code-cache.h"

static void ok(uc_err error) { assert(error == UC_ERR_OK); }
static void reg(uc_engine *uc, int id, uint32_t value) {
    ok(uc_reg_write(uc, id, &value));
}
static uint32_t read_reg(uc_engine *uc, int id) {
    uint32_t value;
    ok(uc_reg_read(uc, id, &value));
    return value;
}

/* Exercise Windows reservation boundaries on every CI host. */
static void check_code_cache_commit(void) {
    const uintptr_t start = 0x10000000;
    const size_t chunk = 4u * 1024u * 1024u;
    const size_t capacity = 2 * chunk;
    const uintptr_t end = start + capacity;
    assert(win32_code_cache_commit_size(0, capacity, 1) == 0);
    assert(win32_code_cache_commit_size(start, 0, start) == 0);
    assert(win32_code_cache_commit_size(start, capacity, start - 1) == 0);
    assert(win32_code_cache_commit_size(start, capacity, end) == 0);
    assert(win32_code_cache_commit_size(start, capacity, start) == chunk);
    assert(win32_code_cache_commit_size(start, capacity, end - chunk) == chunk);
    assert(win32_code_cache_commit_size(start, capacity, end - chunk + 1) == chunk - 1);
    assert(win32_code_cache_commit_size(start, capacity, end - 1) == 1);
    assert(win32_code_cache_commit_size(start, chunk / 4, start) == chunk / 4);
}

/* A small buffer exercises the final partial commit on Windows. Rewriting
 * one instruction also forces repeated translation and cache recycling. */
static void check_small_code_cache(void) {
    uc_engine *uc;
    uint32_t size = 0;
    const uint32_t code[] = {0xe3a00000, 0xe12fff1e}; /* mov r0,#0; bx lr */
    ok(uc_open(UC_ARCH_ARM, UC_MODE_ARM, &uc));
    ok(uc_ctl_set_tcg_buffer_size(uc, (uint32_t)(1u << 20)));
    ok(uc_ctl_get_tcg_buffer_size(uc, &size));
    assert(size == (1u << 20));
    ok(uc_mem_map(uc, 0x1000, 0x1000, UC_PROT_ALL));
    ok(uc_mem_write(uc, 0x1000, code, sizeof(code)));
    reg(uc, UC_ARM_REG_LR, 0x1800);
    for (uint32_t i = 0; i < 16384; ++i) {
        uint32_t value = i & 0xff;
        uint32_t instruction = code[0] | value;
        ok(uc_mem_write(uc, 0x1000, &instruction, sizeof(instruction)));
        ok(uc_ctl_remove_cache(uc, (uint64_t)0x1000, (uint64_t)0x1004));
        ok(uc_emu_start(uc, 0x1000, 0x1800, 0, 0));
        assert(read_reg(uc, UC_ARM_REG_R0) == value);
    }
    ok(uc_close(uc));
}

int main(void) {
    check_code_cache_commit();
    check_small_code_cache();
    const int models[] = {UC_CPU_ARM_1176, UC_CPU_ARM_CORTEX_A15};
    for (unsigned model = 0; model < 2; ++model) {
        uc_engine *uc;
        ok(uc_open(UC_ARCH_ARM, UC_MODE_ARM, &uc));
        ok(uc_ctl_set_cpu_model(uc, models[model]));
        ok(uc_mem_map(uc, 0x1000, 0x2000, UC_PROT_ALL));
        const uint32_t arm[] = {0xee344a00, 0xe12fff1e}; /* vadd s8,s8,s0; bx lr */
        const uint16_t thumb[] = {0x2007, 0x4770}; /* movs r0,#7; bx lr */
        ok(uc_mem_write(uc, 0x1000, arm, sizeof(arm)));
        ok(uc_mem_write(uc, 0x2000, thumb, sizeof(thumb)));
        reg(uc, UC_ARM_REG_C1_C0_2, 0xf00000);
        /* VFP forwarding must retain the original value even when its
         * source GPR is overwritten. Exercise both halves of every D pair. */
        reg(uc, UC_ARM_REG_CPSR, 0x13);
        reg(uc, UC_ARM_REG_FPEXC, 0x40000000);
        for (uint32_t slot = 0; slot < 32; ++slot) {
            uint32_t bits = ((slot >> 1) << 16) | ((slot & 1) << 7);
            uint32_t pc = 0x1100 + 16 * slot;
            uint32_t value = 0x3f800000 + slot;
            const uint32_t moves[] = {
                0xee000a10 | bits, /* vmov sN,r0 */
                0xe3a00000,        /* mov r0,#0 */
                0xee101a10 | bits, /* vmov r1,sN */
                0xe12fff1e,        /* bx lr */
            };
            ok(uc_mem_write(uc, pc, moves, sizeof(moves)));
            reg(uc, UC_ARM_REG_LR, 0x1800);
            reg(uc, UC_ARM_REG_R0, value);
            ok(uc_emu_start(uc, pc, 0x1800, 0, 0));
            assert(read_reg(uc, UC_ARM_REG_R0) == 0);
            assert(read_reg(uc, UC_ARM_REG_R1) == value);
            assert(read_reg(uc, UC_ARM_REG_S0 + slot) == value);
        }
        for (unsigned repeat = 0; repeat < 3; ++repeat) {
            for (unsigned enabled = 0; enabled < 2; ++enabled) {
                /* Nonzero legacy strides are reserved on Cortex-A15. */
                for (unsigned stride = 0; stride < (model == 0 ? 4u : 1u); ++stride) {
                    reg(uc, UC_ARM_REG_CPSR, 0x13);
                    reg(uc, UC_ARM_REG_FPEXC, enabled ? 0x40000000 : 0);
                    reg(uc, UC_ARM_REG_FPSCR, (stride << 20) | 0x10);
                    reg(uc, UC_ARM_REG_LR, 0x1800);
                    reg(uc, UC_ARM_REG_S0, 0x3f000000); /* 0.5 */
                    reg(uc, UC_ARM_REG_S8, 0x41000000); /* 8.0 */
                    uc_err result = uc_emu_start(uc, 0x1000, 0x1800, 0, 0);
                    assert(result == (enabled ? UC_ERR_OK : UC_ERR_INSN_INVALID));
                    assert(read_reg(uc, UC_ARM_REG_S8) ==
                           (enabled ? 0x41080000u : 0x41000000u));
                }
            }
            for (unsigned condition = 0; condition < 3; ++condition) {
                for (unsigned z = 0; z < 2; ++z) {
                    uint32_t it = condition == 0 ? 0 : condition == 1 ? 8 : 0x18;
                    reg(uc, UC_ARM_REG_CPSR, 0x33 | (z << 30) |
                        ((it & 0xfc) << 8) | ((it & 3) << 25));
                    reg(uc, UC_ARM_REG_R0, 11);
                    reg(uc, UC_ARM_REG_LR, 0x1800);
                    ok(uc_emu_start(uc, 0x2001, 0x1800, 0, 0));
                    unsigned execute = condition == 0 ||
                        (condition == 1 ? z != 0 : z == 0);
                    assert(read_reg(uc, UC_ARM_REG_R0) == (execute ? 7u : 11u));
                }
            }
        }
        ok(uc_close(uc));
    }
    puts("ARM dynamic TB state: PASS");
    return 0;
}
