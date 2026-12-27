/* One bounded in-memory report. No storage access inside a timed interval. */
#include "profile.h"
typedef unsigned long long Wide;
enum { PASSES = 5, TARGET_MS = 1000 };
static char report[32768];
static U32 used, failed, rows, screen, font, gpu_active;
static U32 summary[4], frequency, fallbacks;
#ifdef PROFILE_SD
#ifndef PROFILE_POCKETPC
static U32 battery, critical, to_shell, activity;
#endif
static volatile U32 interrupted;
#endif
static const char *const highlights[] = {
    "u32_multiply_add", "f32_add_runtime", "read_2048k", "geometry_2048"
};
static const char *const labels[] = {
    "Integer iter/s", "Float iter/s", "RAM KiB/s", "Triangles/s"
};

static void put(char c) {
    if (used < sizeof(report)) report[used++] = c;
    else failed = 1;
}

static void write_text(const char *s) {
    while (*s) put(*s++);
}

static void decimal(char *s, U32 v) {
    char tmp[10];
    U32 n = 0;
    do { tmp[n++] = '0' + v % 10; v /= 10; } while (v);
    while (n) *s++ = tmp[--n];
    *s = 0;
}

static void field(U32 n) {
    char buf[11];
    decimal(buf,n);
    put(' ');
    write_text(buf);
}

void metadata(const char *key, U32 n) {
    write_text(key);
    field(n);
    write_text("\r\n");
}

void profile_info(const char *key, const char *value) {
    write_text(key);
    put(' ');
    if (value) {
        for (U32 i = 0; i < 2048 && value[i]; ++i)
            put(value[i] < 32 || value[i] > 126 ? '?' : value[i]);
    } else write_text("unknown");
    write_text("\r\n");
}

void profile_error(const char *reason) {
    profile_info("ERROR", reason);
    failed = 1;
}

static void text(U32 dc, int x, int y, const char *s) {
    W16 wide[48];
    U32 n = 0;
    while (s[n] && n < 48) { wide[n] = (unsigned char)s[n]; ++n; }
    ExtTextOutW(dc,x,y,0,0,wide,n,0);
}

static void panel(const char *title, const char *detail, U32 results) {
    U32 dc = GetDC(screen), old = SelectObject(dc,font);
#ifdef PROFILE_POCKETPC
    PatBlt(dc,0,0,GetSystemMetrics(0),GetSystemMetrics(1),0x42);
#else
    PatBlt(dc,0,0,320,240,0x42);
#endif
    SetBkMode(dc,1);
    SetTextColor(dc,0x00ffcc99);
    text(dc,10,12,"HARDWARE DIAG    /    PERFORMANCE");
    SetTextColor(dc,0xffffff);
    text(dc,10,42,title);
    text(dc,10,64,detail);
    if (results) {
        for (U32 i=0; i<4; ++i) {
            char buf[11];
            decimal(buf,summary[i]);
            text(dc,10,98+i*21,labels[i]);
            text(dc,168,98+i*21,summary[i] ? buf : "N/A");
        }
        text(dc,10,207,"Tap / Enter to return");
    } else text(dc,10,207,"Keep the card inserted.");
    SelectObject(dc,old);
    ReleaseDC(screen,dc);
    ValidateRect(screen,0);
}

/* Dispatch system messages only between batches. Do not replay old Play presses. */
static U32 messages(void) {
    struct { U32 hwnd,id,key,param,time; int x,y; } msg;
    U32 action = 0;
    while (PeekMessageW(&msg,0,0,0,1)) {
        if (msg.id == 0x12) { PostQuitMessage(msg.key); return 2; }
        if (msg.id == 0x100) {
            if (msg.key == 13 || msg.key == 0xc1 || msg.key == 32) action = 1;
            if (msg.key == 27 || msg.key == 8) action = 2;
        } else if (msg.id == 0x202) action = 1;
        else DispatchMessageW(&msg);
    }
#ifdef PROFILE_SD
    if (interrupted) return 2;
#endif
    return action;
}

static U32 same(const char *a, const char *b) {
    while (*a && *a == *b) { ++a; ++b; }
    return *a == *b;
}

/* Bound timing by the CE tick clock. Sample QPC only at the two endpoints,
   so a runtime call on every arithmetic block cannot dominate the workload. */
static U32 elapsed_us(U32 ms, Wide begin) {
    U32 coarse = ms * 1000;
    Wide end;
    if (!frequency) return coarse;
    if (QueryPerformanceCounter(&end) && end > begin && end - begin <= (Wide)frequency * 60) {
        Wide us = __rt_udiv64by64((end-begin)*1000000, frequency);
        if (us && us + 50000 >= coarse && us <= coarse + 50000) return (U32)us;
    }
    ++fallbacks;
    return coarse;
}

static U32 cancelled;
U32 profile_cancelled(void) { return cancelled; }
void measure(const char *id, const char *unit, U32 work, Workload run, U32 arg) {
    U32 samples[PASSES], counts[PASSES], times[PASSES];
    if (cancelled) return;
    if (!gpu_active) panel("Running benchmark",id,0);
    if (!run(arg)) { profile_error(id); return; }
    for (U32 p = 0; p < PASSES; ++p) {
        if (messages() == 2) { cancelled = 1; profile_error("cancelled"); return; }
#ifdef PROFILE_POCKETPC
        SystemIdleTimerReset();
#elif defined(PROFILE_SD)
        if (activity) EventModify(activity,3);
#endif
        Wide begin = 0;
        if (frequency && !QueryPerformanceCounter(&begin)) {
            ++fallbacks;
            frequency = 0;
        }
        U32 count = 0, start = GetTickCount(), ms;
        do {
            if (!run(arg)) { profile_error(id); return; }
            ++count;
            ms = GetTickCount() - start;
        } while (ms < TARGET_MS && count < 16777216);
        if (ms < TARGET_MS || ms > 60000) { profile_error("clock"); return; }
        U32 us = elapsed_us(ms,begin);
        Wide rate = __rt_udiv64by64((Wide)count * work * 1000000,us);
        if (!rate || rate > 0xffffffffu) { profile_error(id); return; }
        counts[p] = count;
        times[p] = us;
        U32 j = p;
        while (j && samples[j-1] > rate) { samples[j] = samples[j-1]; --j; }
        samples[j] = (U32)rate;
    }
    write_text("CASE "); write_text(id); put(' '); write_text(unit); field(work);
    for (U32 p=0; p<PASSES; ++p) { field(counts[p]); field(times[p]); }
    field(samples[0]); field(samples[2]); field(samples[4]);
    field((U32)__rt_udiv64by64((Wide)(samples[4]-samples[0])*1000,samples[2]));
    write_text("\r\n");
    ++rows;
    for (U32 i=0; i<4; ++i)
        if (same(id,highlights[i])) summary[i] = samples[2];
}

#ifdef PROFILE_SD
#define REPORT_ROOT L"\\SD Card\\"
#else
#define REPORT_ROOT L"\\Flash Disk\\"
#endif

/* CREATE_NEW preserves earlier runs, including an incomplete interrupted run. */
static U32 save(char *name) {
#ifdef PROFILE_POCKETPC
    /* The card name depends on the device and system language. */
    W16 path[260];
    U32 base=GetModuleFileNameW(0,path,260);
    if (!base || base>=260) return 0;
    while (base && path[base-1]!=L'\\') --base;
    if (!base || base+13>260) return 0;
#else
    W16 path[40];
    U32 base = sizeof(REPORT_ROOT)/sizeof(W16)-1;
    for (U32 i=0;i<base;++i) path[i]=REPORT_ROOT[i];
#endif
    for (U32 id=0; id<10000; ++id) {
        if (id) {
            U32 v=id;
            for (int i=7;i>=4;--i) { name[i]='0'+v%10; v/=10; }
        }
        for (U32 i=0;i<13;++i) path[base+i]=name[i];
        U32 h=CreateFileW(path,0x40000000,0,0,1,0x80,0);
        if (h==0xffffffffu || !h) {
            U32 error=GetLastError();
            if (error==80 || error==183) continue;
            return 0;
        }
        U32 written=0, ok=WriteFile(h,report,used,&written,0);
        return CloseHandle(h) && ok && written==used;
    }
    return 0;
}

void profile_run(U32 window) {
    U32 version[71]={0}, system[9]={0}, memory[8]={0};
#ifdef PROFILE_POCKETPC
    char name[]="PPCBENCH.TXT";
#else
    char name[]="GIZBENCH.TXT";
#endif
    screen=window;
    font=GetStockObject(13);
    used=failed=rows=cancelled=gpu_active=0;
    for (U32 i=0;i<4;i++) summary[i]=0;
    write_text("GIZBENCH 1\r\n");
    profile_info("BUILD",PROFILE_BUILD);
    profile_info("COMPILER",__clang_version__);
#ifdef PROFILE_POCKETPC
    profile_info("PACKAGE","PocketPC");
#elif defined(PROFILE_SD)
    profile_info("PACKAGE","SD");
#else
    profile_info("PACKAGE","PocketHLE");
#endif
    version[0]=sizeof(version);
    if (GetVersionExW(version)) {
        metadata("CE_MAJOR",version[1]); metadata("CE_MINOR",version[2]);
        metadata("CE_BUILD",version[3]);
    } else profile_error("GetVersionExW");
    GetSystemInfo(system);
    metadata("ARCH",system[0]&65535); metadata("CPU_TYPE",system[6]);
    metadata("CPU_LEVEL",system[8]&65535); metadata("PAGE_BYTES",system[1]);
    memory[0]=sizeof(memory);
    GlobalMemoryStatus(memory);
    metadata("RAM_BYTES",memory[2]); metadata("FREE_BYTES",memory[3]);
    U32 tick=GetTickCount(), delta=0;
    for (U32 i=0;i<32 && !delta;++i) { Sleep(1); delta=GetTickCount()-tick; }
    metadata("OBSERVED_TICK_MS",delta);
    Wide hz=0;
    frequency=QueryPerformanceFrequency(&hz) && hz<=0xffffffffu ? (U32)hz : 0;
    fallbacks=0;
    metadata("QPC_HZ",frequency);
    profile_integer();
    profile_floating();
    if (!cancelled) profile_memory();
    if (!cancelled) {
        panel("GPU benchmarks","Rendering may flash or go dark.",0);
        gpu_active=1;
        profile_graphics(window);
        gpu_active=0;
    }
    if (cancelled) return;
    metadata("QPC_FALLBACKS",fallbacks);
    metadata(failed ? "FAIL" : "END",rows);
    U32 checksum=2166136261u;
    for (U32 i=0;i<used;++i) checksum=(checksum^(unsigned char)report[i])*16777619u;
    metadata("CHECK",checksum);
    U32 saved=used<sizeof(report) && save(name);
    SetFocus(screen);
    if (messages()==2) return;
#ifdef PROFILE_POCKETPC
    const char *complete="Saved beside HardwareDiag.exe";
#elif defined(PROFILE_SD)
    const char *complete="Saved to SD Card";
#else
    const char *complete="Saved to Flash Disk";
#endif
    panel(saved ? (failed ? "Partial results saved" : complete) : "Report write failed",
          saved ? name : "Check free space and write access.",1);
    while (!messages()) Sleep(25);
}

#ifdef PROFILE_SD
static U32 window_proc(U32 h,U32 m,U32 w,U32 l) {
#ifndef PROFILE_POCKETPC
    if (m && (m==battery || m==critical || m==to_shell)) interrupted=1;
#endif
    if (m==16 || m==8) {
        interrupted=1;
        return 0;
    }
    if (m==15) { ValidateRect(h,0); return 0; }
    if (m==2) { PostQuitMessage(0); return 0; }
    return DefWindowProcW(h,m,w,l);
}

static U32 console(void) {
    struct {U32 style; void *proc; int ce,we; U32 instance,icon,cursor,brush; const W16 *menu,*name;} wc={0};
#ifdef PROFILE_POCKETPC
    int width=GetSystemMetrics(0), height=GetSystemMetrics(1);
    const char *prompt="Tap to start. About 10 min.";
#else
    int width=320, height=240;
    const char *prompt="Play to start. About 7 minutes.";
    /* The battery message names are spelled this way by GTShell. */
    battery=RegisterWindowMessageW(L"LOWBATERY_MSG");
    critical=RegisterWindowMessageW(L"CRITICALBATERY_MSG");
    to_shell=RegisterWindowMessageW(L"SWITCHTOSHELL_MSG");
#endif
    wc.proc=window_proc;
    wc.instance=GetModuleHandleW(0);
    wc.name=L"HardwareDiag";
    if (!RegisterClassW(&wc)) return 1;
    screen=CreateWindowExW(0,wc.name,L"HARDWARE DIAG",0x86000000,0,0,width,height,0,0,wc.instance,0);
    if (!screen) return 1;
    ShowWindow(screen,1);
    SetFocus(screen);
    font=GetStockObject(13);
    panel("Run performance benchmark",prompt,0);
    U32 key;
    while (!(key=messages())) Sleep(25);
    if (key==1) {
#ifndef PROFILE_POCKETPC
        activity=CreateEventW(0,0,0,L"PowerManager/ActivityTimer/UserActivity");
#endif
        profile_run(screen);
#ifndef PROFILE_POCKETPC
        if (activity) CloseHandle(activity);
#endif
    }
    DestroyWindow(screen);
    return 0;
}

U32 sd_main(void) {
    U32 mutex=CreateMutexW(0,0,L"HardwareDiagPerformance");
    if (!mutex) return 1;
    U32 result=GetLastError()==183 ? 0 : console();
    CloseHandle(mutex);
    return result;
}
#endif
