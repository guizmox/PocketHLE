#include "profile.h"

static volatile U32 *source, *dest, sink;
enum { WORDS=512*1024, STEPS=16384 };

/* Always inline the exact same work into both instruction sets. */
static __attribute__((always_inline)) inline U32 integer_loop(void) {
    U32 x=0x12345678;
    for (U32 i=0;i<16384;++i) {
        x ^= x<<13; x ^= x>>17; x ^= x<<5;
        x=x*1664525u+1013904223u;
    }
    sink=x;
    return x==0xef7a1aa1u;
}

static U32 arm_loop(U32 arg) { (void)arg; return integer_loop(); }
__attribute__((target("thumb"),noinline))
static U32 thumb_loop(U32 arg) { (void)arg; return integer_loop(); }

static U32 branch(U32 mask) {
    U32 x=12345, sum=0;
    for (U32 i=0;i<4096;++i) {
        x=x*1664525u+1013904223u;
        /* Force a real conditional branch instead of ARM predication. */
        __asm__ volatile("tst %1,%2\nbeq 1f\nadd %0,%0,%1\n1:"
                         : "+&r"(sum) : "r"(x), "r"(mask) : "cc");
    }
    sink=sum;
    return sum==(mask ? 0x27a87666u : 0u);
}

static volatile int matrix[16];
static U32 transform(U32 arg) {
    U32 result=0;
    (void)arg;
    for (int i=0;i<1024;++i) {
        for (int j=0;j<16;j+=4) {
            int v=matrix[j]*i+matrix[j+1]*(i+1)+matrix[j+2]*(i+2)+matrix[j+3]*256;
            result+=(U32)(v>>8);
        }
    }
    sink=result;
    return result==0x398f0u;
}

/* These constants form a full-period permutation for every power-of-two size. */
static U32 next(U32 i) { return i*1664525u+1013904223u; }

static U32 read_words(U32 n) {
    U32 sum=0;
    for (U32 i=0;i<n;++i) sum+=source[i];
    sink=sum;
    return sum==((n>>1)*(n-1)*1664525u+n*1013904223u);
}

static U32 chase(U32 mask) {
    U32 index=0;
    for (U32 i=0;i<STEPS;++i) index=source[index]&mask;
    sink=index;
    return index==(0x14000u&mask);
}

static U32 stride(U32 step) {
    U32 sum=0;
    for (U32 i=0;i<STEPS;++i) sum+=source[(i*step)&(WORDS-1)];
    sink=sum;
    switch (step) {
        case 8: return sum==0x96cac000u;
        case 64: return sum==0x8c6fc000u;
        default: return sum==0xb657c000u;
    }
}

static U32 transfer(U32 type) {
    if (type==0) for (U32 i=0;i<WORDS;++i) dest[i]=i;
    if (type==1) for (U32 i=0;i<WORDS;++i) dest[i]=source[i];
    if (type==2) WinCeMemcpy((void*)dest,(void*)source,WORDS*4);
    if (type==3) WinCeMemset((void*)dest,0x55,WORDS*4);
    if (type==4) WinCeMemcpy((char*)dest+1,(void*)source,WORDS*4);
    return 1;
}

void profile_memory(void) {
    static const char *const reads[] = {
        "read_1k","read_2k","read_4k","read_8k","read_16k","read_32k",
        "read_64k","read_128k","read_256k","read_512k","read_1024k","read_2048k"
    };
    static const char *const chains[] = {
        "chase_1k","chase_2k","chase_4k","chase_8k","chase_16k","chase_32k",
        "chase_64k","chase_128k","chase_256k","chase_512k","chase_1024k","chase_2048k"
    };
    static const char *const transfers[] = {
        "write_arm","copy_arm","copy_runtime","fill_runtime","copy_offset_1"
    };
    measure("arm_mixed","iter/s",16384,arm_loop,0);
    measure("thumb_mixed","iter/s",16384,thumb_loop,0);
    measure("branch_constant","iter/s",4096,branch,0);
    measure("branch_mixed","iter/s",4096,branch,0x80000000u);
    for (U32 i=0;i<16;++i) matrix[i]=i+1;
    measure("matrix_fixed","vector/s",1024,transform,0);
    if (profile_cancelled()) return;
    source=VirtualAlloc(0,WORDS*4,0x3000,4);
    dest=VirtualAlloc(0,WORDS*4+4,0x3000,4);
    if (!source || !dest) { profile_error("VirtualAlloc"); goto cleanup; }
    for (U32 i=0;i<WORDS;++i) source[i]=next(i);
    for (U32 i=0;i<12;++i) {
        measure(reads[i],"KiB/s",1u<<i,read_words,256u<<i);
        measure(chains[i],"access/s",STEPS,chase,(256u<<i)-1);
    }
    measure("stride_32","access/s",STEPS,stride,8);
    measure("stride_256","access/s",STEPS,stride,64);
    measure("stride_4096","access/s",STEPS,stride,1024);
    for (U32 type=0;type<5;++type) {
        measure(transfers[type],"KiB/s",2048,transfer,type);
        if (profile_cancelled()) break;
        for (U32 i=0;i<WORDS;++i) {
            U32 want=type==0 ? i : type==3 ? 0x55555555u : source[i];
            if (type==4) {
                for (U32 b=0;b<4;b++)
                    if (((volatile unsigned char*)dest)[1+i*4+b] != ((want>>(8*b))&255)) {
                        profile_error(transfers[type]); goto cleanup;
                    }
            } else if (dest[i]!=want) { profile_error(transfers[type]); break; }
        }
    }
cleanup:
    if (dest && !VirtualFree((void*)dest,0,0x8000)) profile_error("VirtualFree dest");
    if (source && !VirtualFree((void*)source,0,0x8000)) profile_error("VirtualFree source");
}
