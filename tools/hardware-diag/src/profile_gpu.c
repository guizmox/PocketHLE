#include "profile.h"
#include "gles_workloads.h"

LOAD(void,glDrawElements,(U32,int,U32,const void*));
LOAD(void,glNormal3x,(int,int,int));
static U32 display, surface, serial;
static unsigned short indices[1536];
static _Alignas(4) unsigned char texels[256*256*2];
enum { INDEXED=10, STRIP, FLOATS, LIGHT1, LIGHT2, DEPTH, FILL1, FILL4,
       TEX32, TEX256, UPLOAD, PRESENT, MIXED, MIXED_CPU, MIXED_FILL };

static U32 batch(U32 test) {
    for (U32 i=0;i<BATCH_FRAMES;i++) {
        if (test<CASES) frame(test,serial++);
        else if (test==UPLOAD) {
            glTexImage2D(0x0de1,0,0x1907,256,256,0,0x1907,0x8363,texels);
        } else if (test==PRESENT) {
            frame(0,0);
            if (!eglSwapBuffers(display,surface)) return 0;
        } else if (test>=MIXED) {
            setup(5,0);
            frame(5,serial++);
            if (test==MIXED_CPU) {
                for (U32 j=0;j<3;j++) frame(5,serial++);
            }
            glVertexPointer(2,FIXED,0,original+512*6);
            glEnable(0x0de1);
            glEnableClientState(0x8078);
            glEnable(0x0be2);
            glColor4x(65536,65536,65536,32768);
            for (U32 j=0;j<(test==MIXED_FILL?16u:4u);j++) glDrawArrays(TRIANGLES,0,6);
        } else {
            glClear(test==DEPTH ? 0x4100 : 0x4000);
            if (test==INDEXED) glDrawElements(TRIANGLES,1536,0x1403,indices);
            else if (test==STRIP) glDrawArrays(5,0,514);
            else if (test>=FILL1) {
                U32 layers=test==FILL1 ? 1 : test==FILL4 ? 4 : 16;
                for (U32 j=0;j<layers;++j) glDrawArrays(TRIANGLES,0,6);
            } else glDrawArrays(TRIANGLES,0,1536);
        }
    }
    complete_batch();
    return glGetError()==0;
}

static void test_geometry(U32 test) {
    if (test==STRIP) {
        for (int i=0;i<514;i++) {
            vertices[2*i]=-65536+(i/2)*512;
            vertices[2*i+1]=(i&1)?2048:-2048;
        }
    }
    if (test==FLOATS) {
        /* IEEE single, exactly the same coordinates as the fixed-point case. */
        static float positions[3072];
        for (U32 i=0;i<3072;i++) {
            U32 bits=__muls(__itos(vertices[i]),0x37800000);
            __builtin_memcpy(positions+i,&bits,4);
        }
        glVertexPointer(2,0x1406,0,positions);
    }
    if (test==LIGHT1 || test==LIGHT2) {
        glNormal3x(0,0,65536);
        glEnable(0x0b50); glEnable(0x4000);
        if (test==LIGHT2) glEnable(0x4001);
    }
    if (test==DEPTH) glEnable(0x0b71);
}

#ifdef PROFILE_POCKETPC
LOAD(U32,eglQuerySurface,(U32,U32,int,int*));
LOAD(void,glScissor,(int,int,int,int));
#endif
LOAD(void,glGetIntegerv,(U32,int*));
LOAD(void,glActiveTexture,(U32));
LOAD(void,glClientActiveTexture,(U32));
LOAD(void,glLoadMatrixx,(const int*));

enum { LABEL_SIZE=48 };
static const char *pass_name(char *label,const char *id,U32 vga) {
    if (!vga) return id;
    __builtin_memcpy(label,"vga_",4);
    U32 i=4;
    while (*id && i<LABEL_SIZE-1) label[i++]=*id++;
    label[i]=0;
    return label;
}

/* Paired driver workloads. Only the presentation series swaps inside the
 * timed loop. All other cases finish the same eight-frame batch. */
enum Probe {
    SINGLE, DUAL, STATIC_STATE, REPEAT_STATE, SWITCH_TEXTURE, SWITCH_MATRIX,
    CLEAR_COLOR, CLEAR_DEPTH, CLEAR_BOTH, SWAP_1, SWAP_4, SWAP_8, SWAP_16
};
static const char *const probes[]={
    "texture_single","texture_dual","state_static","state_repeat",
    "state_texture","state_matrix","clear_color","clear_depth","clear_both",
    "swap_1","swap_4","swap_8","swap_16"
};
static U32 textures[2];

static U32 driver_batch(U32 test) {
    static const int matrices[2][16]={
        {65536,0,0,0, 0,65536,0,0, 0,0,65536,0, 0,0,0,65536},
        {65536,0,0,0, 0,65536,0,0, 0,0,65536,0, 8192,0,0,65536}
    };
    static const U32 masks[]={0x4000,0x0100,0x4100};
    static const U32 layers[]={1,4,8,16};
    for (U32 i=0;i<BATCH_FRAMES;i++) {
        if (test>=CLEAR_COLOR && test<=CLEAR_BOTH) {
            glClear(masks[test-CLEAR_COLOR]);
            /* Keep consecutive clears from collapsing into the last one. */
            glFinish();
            continue;
        }
        glClear(0x4000);
        if (test>=STATIC_STATE && test<=SWITCH_MATRIX) {
            /* Small quads keep fill cost low. Repeat issues the same calls
             * as both alternating cases without changing either value. */
            for (U32 j=0;j<64;j++) {
                if (test!=STATIC_STATE) {
                    glBindTexture(0x0de1,textures[test==SWITCH_TEXTURE ? j&1 : 0]);
                    glLoadMatrixx(matrices[test==SWITCH_MATRIX ? j&1 : 0]);
                }
                glDrawArrays(TRIANGLES,0,6);
            }
        } else {
            U32 count=test>=SWAP_1 ? layers[test-SWAP_1] : 4;
            for (U32 j=0;j<count;j++) glDrawArrays(TRIANGLES,0,6);
            if (test>=SWAP_1 && !eglSwapBuffers(display,surface)) return 0;
        }
    }
    if (test<CLEAR_COLOR || test>CLEAR_BOTH) complete_batch();
    return glGetError()==0;
}

static void texture_unit(U32 unit) {
    glActiveTexture(0x84c0+unit);
    glClientActiveTexture(0x84c0+unit);
}

static U32 driver_pass(U32 vga,int units) {
    static const int small[]={-4096,-4096,4096,-4096,-4096,4096,
                              -4096,4096,4096,-4096,4096,4096};
    prepare(8);
    for (int i=1;i>=0;i--) {
        glBindTexture(0x0de1,textures[i]);
        glTexImage2D(0x0de1,0,0x1907,64,64,0,0x1907,0x8363,texels);
        setup(8,textures[i]);
    }
    if (glGetError()) { profile_error("driver textures"); return 0; }
    for (U32 t=0;t<sizeof(probes)/sizeof(*probes) && !profile_cancelled();t++) {
        if (t==DUAL && units<2) continue;
        char label[LABEL_SIZE];
        const char *id=pass_name(label,probes[t],vga);
        setup(t>=SWAP_1?9:8,textures[0]);
        if (t==DUAL) {
            texture_unit(1);
            setup(8,textures[1]);
            texture_unit(0);
        }
        if (t>=STATIC_STATE && t<=SWITCH_MATRIX)
            glVertexPointer(2,FIXED,0,small);
        if (glGetError()) profile_error(id);
        else measure(id,"frame/s",BATCH_FRAMES,driver_batch,t);
        if (t==DUAL) {
            texture_unit(1);
            glDisableClientState(0x8078);
            glDisable(0x0de1);
            texture_unit(0);
        }
        if (glGetError() || !eglSwapBuffers(display,surface)) {
            profile_error("driver presentation"); return 0;
        }
    }
    return 1;
}

static U32 run_pass(int units,U32 common,int width,int height,U32 vga) {
    static const char *const extra[]={
        "indexed","strip","float_vertices","light_1","light_2","depth",
        "fill_1","fill_4","texture_32","texture_256","upload_256","present","mixed","mixed_cpu","mixed_fill"
    };
    glViewport(0,0,width,height);
#ifdef PROFILE_POCKETPC
    /* A viewport alone does not restrict glClear on a larger surface. */
    glScissor(0,0,width,height);
    glEnable(0x0c11);
    int viewport[4]={0};
    glGetIntegerv(0x0ba2,viewport);
    if (glGetError() || viewport[2]!=width || viewport[3]!=height) {
        profile_error("viewport"); return 0;
    }
    metadata(vga?"VGA_WIDTH":"QVGA_WIDTH",width);
    metadata(vga?"VGA_HEIGHT":"QVGA_HEIGHT",height);
#endif
    for (U32 t=0;t<=MIXED_FILL && !profile_cancelled();t++) {
        const char *id=t<CASES ? names[t] : extra[t-CASES];
        if (t==FLOATS && !common) {
            if (!vga) profile_info("SKIP",id);
            continue;
        }
        char label[LABEL_SIZE];
        id=pass_name(label,id,vga);
        U32 base=t<CASES ? t : t>=MIXED ? 9 : t>=TEX32 && t<=UPLOAD ? 8 :
                 t==FILL1 || t==FILL4 ? 6 : 0;
        U32 size=t==TEX32 ? 32 : t==TEX256 || t==UPLOAD ? 256 : 64;
        glTexImage2D(0x0de1,0,0x1907,size,size,0,0x1907,0x8363,texels);
        prepare(base); setup(base,textures[0]);
        if (t>=MIXED) {
            for (U32 i=0;i<12;i++) original[512*6+i]=vertices[i];
            prepare(5);
        }
        test_geometry(t);
        serial=0;
        if (glGetError()) { profile_error(id); continue; }
        if (t==6) {
            unsigned char pixel[4]={0};
            frame(6,0);
            glReadPixels(width/2,height/2,1,1,0x1908,0x1401,pixel);
            if (glGetError() || !(pixel[0]|pixel[1]|pixel[2])) {
                profile_error("fill readback"); return 0;
            }
        }
        if (t==UPLOAD) measure(id,"KiB/s",128*BATCH_FRAMES,batch,t);
        else if (t>=PRESENT) measure(id,"frame/s",BATCH_FRAMES,batch,t);
        else if ((t>=6 && t<CASES) || t>=FILL1)
            measure(id,"Kipixel/s",(t==FILL1?1:t==FILL4?4:16)*(width*height/1024)*BATCH_FRAMES,batch,t);
        else measure(id,"tri/s",triangles[base]*BATCH_FRAMES,batch,t);
        if (!eglSwapBuffers(display,surface)) { profile_error("eglSwapBuffers"); return 0; }
    }
    return !profile_cancelled() && driver_pass(vga,units);
}

void profile_graphics(U32 window) {
    static const int attrs[]={0x3024,5,0x3023,6,0x3022,5,0x3025,16,0x3033,4,0x3038};
    U32 module=LoadLibraryW(L"libGLES_CM.dll"), common=module!=0;
    U32 context=0,config=0;
    int units=0;
    textures[0]=textures[1]=0;
    int major=0,minor=0,count=0;
    display=surface=0;
    if (!module) module=LoadLibraryW(L"libGLES_CL.dll");
    if (!module) { profile_error("GLES library"); return; }
    profile_info("GLES",common?"CM":"CL");
#define RESOLVE(name) name=(void*)GetProcAddressA(module,#name); \
    if(!name){profile_error("missing " #name);goto done;}
    GLES_FUNCTIONS(RESOLVE)
    /* ES 1.0 drivers can expose only the fixed-point enum setter. */
    glTexParameteri=(void*)GetProcAddressA(module,"glTexParameteri");
    if (!glTexParameteri) glTexParameteri=(void*)GetProcAddressA(module,"glTexParameterx");
    if (!glTexParameteri) { profile_error("texture parameters"); goto done; }
    RESOLVE(glDrawElements)
    RESOLVE(glNormal3x)
#ifdef PROFILE_POCKETPC
    RESOLVE(eglQuerySurface)
    RESOLVE(glScissor)
#endif
    RESOLVE(glGetIntegerv)
    RESOLVE(glActiveTexture)
    RESOLVE(glClientActiveTexture)
    RESOLVE(glLoadMatrixx)
#undef RESOLVE
    display=eglGetDisplay(0);
    if (!display || !eglInitialize(display,&major,&minor)) { profile_error("eglInitialize"); goto done; }
    if (!eglChooseConfig(display,attrs,&config,1,&count) || !count) {
        profile_error("eglChooseConfig"); goto cleanup;
    }
    surface=eglCreateWindowSurface(display,config,window,0);
    context=eglCreateContext(display,config,0,0);
    if (!surface || !context || !eglMakeCurrent(display,surface,surface,context)) {
        profile_error("EGL surface/context"); goto cleanup;
    }
    profile_info("GL_VENDOR",glGetString(0x1f00));
    profile_info("GL_RENDERER",glGetString(0x1f01));
    profile_info("GL_VERSION",glGetString(0x1f02));
    profile_info("GL_EXTENSIONS",glGetString(0x1f03));
    glClearColorx(0,0,0,65536);
    glGetIntegerv(0x84e2,&units);
    if (glGetError() || units<1) { profile_error("texture units"); goto cleanup; }
    metadata("TEXTURE_UNITS",units);
    glGenTextures(2,textures);
    glBindTexture(0x0de1,textures[0]);
    if (glGetError() || !textures[0] || !textures[1]) { profile_error("texture allocation"); goto cleanup; }
    for (U32 i=0;i<sizeof(texels);i++) texels[i]=(i&16)?255:127;
    for (U32 i=0;i<1536;i++) indices[i]=i;
#ifdef PROFILE_POCKETPC
    int w=0,h=0;
    if (!eglQuerySurface(display,surface,0x3057,&w) ||
        !eglQuerySurface(display,surface,0x3056,&h) || w<=0 || h<=0) {
        profile_error("eglQuerySurface"); goto cleanup;
    }
    metadata("SURFACE_WIDTH",w);
    metadata("SURFACE_HEIGHT",h);
    int portrait=h>w;
    int width=portrait?240:320, height=portrait?320:240;
    if (w<width || h<height) { profile_error("surface below QVGA"); goto cleanup; }
    if (!run_pass(units,common,width,height,0) || profile_cancelled()) goto cleanup;
    if (w>=2*width && h>=2*height) run_pass(units,common,2*width,2*height,1);
    else profile_info("VGA","unavailable");
#else
    run_pass(units,common,320,240,0);
#endif
cleanup:
    if (textures[0] || textures[1]) glDeleteTextures(2,textures);
    eglMakeCurrent(display,0,0,0);
    if (context) eglDestroyContext(display,context);
    if (surface) eglDestroySurface(display,surface);
    eglTerminate(display);
done:
    FreeLibrary(module);
}
