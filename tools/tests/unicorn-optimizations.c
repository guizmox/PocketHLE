/* Standalone regression test for the bundled Unicorn engine (ARM only).
 * cc -Ivendor/unicorn-engine-sys/include tools/tests/unicorn-optimizations.c \
 *    -L<unicorn-build> -Wl,-rpath,<unicorn-build> -lunicorn -o optimizations-test
 */
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <unicorn/unicorn.h>
#include <unicorn/arm.h>

/* Numeric ABI shared with pocket-cpu's Rust bindings. */
_Static_assert(UC_CTL_READ(0x504D, 1) == 0x8400504Du, "work counter");
_Static_assert(UC_CTL_WRITE(0x504D, 2) == 0x4800504Du, "work weights");
_Static_assert(UC_CTL_WRITE(0x504E, 1) == 0x4400504Eu, "slice budget");
_Static_assert(UC_CTL_WRITE(0x504F, 1) == 0x4400504Fu, "memory costs");

static void ok(uc_err error) { assert(error == UC_ERR_OK); }
static void reg(uc_engine *uc, int id, uint32_t value) {
    ok(uc_reg_write(uc, id, &value));
}
static uint32_t r0(uc_engine *uc) {
    uint32_t value; ok(uc_reg_read(uc, UC_ARM_REG_R0, &value)); return value;
}
static void writes(uc_engine *uc, uc_mem_type type, uint64_t address,
                   int size, int64_t value, void *opaque) {
    (void)uc; (void)type; (void)address; (void)size; (void)value;
    ++*(unsigned *)opaque;
}
int main(void) {
    {
        uc_engine *uc;
        ok(uc_open(UC_ARCH_ARM, UC_MODE_ARM, &uc));
        /* Supply the payload even for malformed controls. */
        assert(uc_ctl(uc, UC_CTL_WRITE(0x5049, 0), UINT64_C(0)) == UC_ERR_ARG);
        assert(uc_ctl(uc, UC_CTL_WRITE(0x504C, 0), 0u) == UC_ERR_ARG);
        ok(uc_mem_map(uc, 0x1000, 0x4000, UC_PROT_ALL));
        /* Private executable RAM data writes still invoke the write hook. */
        uint32_t store[] = {0xe5810000, 0xe12fff1e}; /* str r0,[r1]; bx lr */
        ok(uc_mem_write(uc, 0x1000, store, sizeof(store)));
        reg(uc, UC_ARM_REG_R1, 0x2000); reg(uc, UC_ARM_REG_LR, 0x1008);
        unsigned count = 0; uc_hook hook;
        ok(uc_hook_add(uc, &hook, UC_HOOK_MEM_WRITE, (void *)writes, &count, 1, 0));
        for (unsigned i = 1; i <= 4; ++i) {
            reg(uc, UC_ARM_REG_R0, i);
            ok(uc_emu_start(uc, 0x1000, 0x1008, 0, 0));
        }
        uint32_t data; ok(uc_mem_read(uc, 0x2000, &data, sizeof(data)));
        assert(data == 4 && count == 4);
        ok(uc_hook_del(uc, hook));
        ok(uc_mem_protect(uc, 0x2000, 0x1000, UC_PROT_READ));
        assert(uc_emu_start(uc, 0x1000, 0x1008, 0, 0) == UC_ERR_WRITE_PROT);
        ok(uc_mem_protect(uc, 0x2000, 0x1000, UC_PROT_ALL));
        /* A guest store must invalidate code already translated on that page. */
        uint32_t code[] = {0xe3a00001, 0xe12fff1e};
        ok(uc_mem_write(uc, 0x4000, code, sizeof(code)));
        reg(uc, UC_ARM_REG_LR, 0x4008);
        ok(uc_emu_start(uc, 0x4000, 0x4008, 0, 0)); assert(r0(uc) == 1);
        reg(uc, UC_ARM_REG_R0, 0xe3a00002); reg(uc, UC_ARM_REG_R1, 0x4000);
        reg(uc, UC_ARM_REG_LR, 0x1008);
        ok(uc_emu_start(uc, 0x1000, 0x1008, 0, 0));
        reg(uc, UC_ARM_REG_LR, 0x4008);
        ok(uc_emu_start(uc, 0x4000, 0x4008, 0, 0)); assert(r0(uc) == 2);
        /* Alternate code and data on one page. After the last TB is
         * removed, the next store may become direct. Translating again
         * must re-arm that write even if the host page was seen before. */
        const uint32_t rewrite[] = {
            0xe2855001, /* add r5,r5,#1  (change the MOV immediate) */
            0xe5845000, /* str r5,[r4] */
            0xe12fff34, /* blx r4 */
            0xe0877000, /* add r7,r7,r0 */
            0xe2566001, /* subs r6,r6,#1 */
            0x1afffff9, /* bne loop */
        };
        ok(uc_mem_write(uc, 0x1100, rewrite, sizeof(rewrite)));
        reg(uc, UC_ARM_REG_R4, 0x4000);
        reg(uc, UC_ARM_REG_R5, 0xe3a00000);
        reg(uc, UC_ARM_REG_R6, 128);
        reg(uc, UC_ARM_REG_R7, 0);
        ok(uc_emu_start(uc, 0x1100, 0x1100 + sizeof(rewrite), 0, 0));
        uint32_t sum;
        ok(uc_reg_read(uc, UC_ARM_REG_R7, &sum));
        assert(sum == 128 * 129 / 2);
        reg(uc, UC_ARM_REG_LR, 0x4008);
        /* Unmapping/remapping must discard cached destinations and translations. */
        ok(uc_mem_unmap(uc, 0x4000, 0x1000));
        ok(uc_mem_map(uc, 0x4000, 0x1000, UC_PROT_ALL));
        code[0] = 0xe3a00003;
        ok(uc_mem_write(uc, 0x4000, code, sizeof(code)));
        ok(uc_emu_start(uc, 0x4000, 0x4008, 0, 0)); assert(r0(uc) == 3);
        /* Shared host RAM aliases retain conservative invalidation behavior. */
        void *shared = calloc(1, 0x1000); assert(shared);
        ok(uc_mem_map_ptr(uc, 0x6000, 0x1000, UC_PROT_ALL, shared));
        ok(uc_mem_map_ptr(uc, 0x7000, 0x1000, UC_PROT_ALL, shared));
        ok(uc_mem_write(uc, 0x6000, code, sizeof(code)));
        reg(uc, UC_ARM_REG_LR, 0x6008);
        ok(uc_emu_start(uc, 0x6000, 0x6008, 0, 0)); assert(r0(uc) == 3);
        reg(uc, UC_ARM_REG_R0, 0xe3a00004); reg(uc, UC_ARM_REG_R1, 0x7000);
        reg(uc, UC_ARM_REG_LR, 0x1008);
        ok(uc_emu_start(uc, 0x1000, 0x1008, 0, 0));
        reg(uc, UC_ARM_REG_LR, 0x6008);
        ok(uc_emu_start(uc, 0x6000, 0x6008, 0, 0)); assert(r0(uc) == 4);
        ok(uc_close(uc)); free(shared);
    }
    puts("Fixed native optimizations: hooks, permissions, invalidation and shared aliases passed.");
    return 0;
}
