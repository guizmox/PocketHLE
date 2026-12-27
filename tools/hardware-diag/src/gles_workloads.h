/* Shared fixed-point frame generation. No timing or report policy here. */
#define FIXED 0x140c
#define TRIANGLES 4
#define MAX_TRIANGLES 8192
#define CASES 10
#define BATCH_FRAMES 8
#define LOAD(ret,name,args) static ret (*name) args
LOAD(U32,eglGetDisplay,(U32));LOAD(U32,eglInitialize,(U32,int*,int*));
LOAD(U32,eglChooseConfig,(U32,const int*,U32*,int,int*));
LOAD(U32,eglCreateWindowSurface,(U32,U32,U32,const int*));LOAD(U32,eglCreateContext,(U32,U32,U32,const int*));
LOAD(U32,eglMakeCurrent,(U32,U32,U32,U32));LOAD(U32,eglSwapBuffers,(U32,U32));
LOAD(U32,eglDestroySurface,(U32,U32));LOAD(U32,eglDestroyContext,(U32,U32));LOAD(U32,eglTerminate,(U32));
LOAD(const char*,glGetString,(U32));LOAD(U32,glGetError,(void));LOAD(void,glFinish,(void));
LOAD(void,glViewport,(int,int,int,int));LOAD(void,glClearColorx,(int,int,int,int));LOAD(void,glClear,(U32));
LOAD(void,glEnable,(U32));LOAD(void,glDisable,(U32));LOAD(void,glEnableClientState,(U32));LOAD(void,glDisableClientState,(U32));
LOAD(void,glVertexPointer,(int,U32,int,const void*));LOAD(void,glTexCoordPointer,(int,U32,int,const void*));
LOAD(void,glColor4x,(int,int,int,int));LOAD(void,glDrawArrays,(U32,int,int));
LOAD(void,glMatrixMode,(U32));LOAD(void,glLoadIdentity,(void));LOAD(void,glRotatex,(int,int,int,int));
LOAD(void,glGenTextures,(int,U32*));LOAD(void,glBindTexture,(U32,U32));LOAD(void,glDeleteTextures,(int,const U32*));
LOAD(void,glTexImage2D,(U32,int,int,int,int,int,U32,U32,const void*));LOAD(void,glTexParameteri,(U32,U32,int));
LOAD(void,glTexEnvx,(U32,U32,int));LOAD(void,glBlendFunc,(U32,U32));LOAD(void,glReadPixels,(int,int,int,int,U32,U32,void*));
static int vertices[MAX_TRIANGLES*6],original[MAX_TRIANGLES*6],uv[12];
static const char *const names[CASES]={"geometry_512","geometry_2048","geometry_8192","draw_calls_128","matrix_animated","vertices_rebuilt","fill_solid","fill_texture_nearest","fill_texture_linear","fill_texture_blend"};
/* Pairwise comparisons: first three sweep geometry; cases 3..5 use case 0;
   fill cases use identical overlapping fullscreen geometry. */
static const U32 triangles[CASES]={512,2048,8192,512,512,512,32,32,32,32};
static void prepare(U32 c){U32 i,n=triangles[c];int x,y;for(i=0;i<n;i++){
 if(c>=6){/* 16 fullscreen quads = 16 writes per pixel. */
  static const int quad[12]={-65536,-65536,65536,-65536,-65536,65536,-65536,65536,65536,-65536,65536,65536};
  U32 j;for(j=0;j<6;j++)vertices[i*6+j]=quad[(i&1)*6+j];
 }else{/* Small visible nondegenerate triangles: fixed size, no culling/depth rejection. */
  x=-40000+(int)(i%32)*2450;y=-40000+(int)((__rt_udiv(n,i*37)+i/32)%32)*2450;
  vertices[i*6]=x;vertices[i*6+1]=y;vertices[i*6+2]=x+700;vertices[i*6+3]=y;vertices[i*6+4]=x;vertices[i*6+5]=y+1400;
 }}for(i=0;i<n*6;i++)original[i]=vertices[i];}
static void setup(U32 c,U32 texture){U32 i;static const int texcoords[12]={0,0,65536,0,0,65536,0,65536,65536,0,65536,65536};
 glDisable(0x0be2);glDisable(0x0b71);glDisable(0x0b44);glDisable(0x0b50);glDisable(0x0de1);glDisable(0x0bd0);glDisableClientState(0x8076);glDisableClientState(0x8078);
 glMatrixMode(0x1701);glLoadIdentity();glMatrixMode(0x1700);glLoadIdentity();glColor4x(65536,45000,18000,65536);
 glEnableClientState(0x8074);glVertexPointer(2,FIXED,0,vertices);
 if(c>=7){for(i=0;i<12;i++)uv[i]=texcoords[i];glEnable(0x0de1);glBindTexture(0x0de1,texture);glTexEnvx(0x2300,0x2200,0x2100);glTexParameteri(0x0de1,0x2801,c==7?0x2600:0x2601);glTexParameteri(0x0de1,0x2800,c==7?0x2600:0x2601);
 glEnableClientState(0x8078);glTexCoordPointer(2,FIXED,0,uv);
 if(c==9){glEnable(0x0be2);glBlendFunc(0x0302,0x0303);glColor4x(65536,45000,18000,32768);}}
}
static void frame(U32 c,U32 frame_index){U32 i,n=triangles[c];int delta=(int)(frame_index%17)*16;
 glClear(0x4000);
 if(c==4){glLoadIdentity();glRotatex((int)(frame_index%360)*65536,0,0,65536);}
 if(c==5){/* Regenerate every coordinate from immutable source, no accumulated drift. */for(i=0;i<n*6;i++)vertices[i]=original[i]+delta;}
 if(c>=6){for(i=0;i<16;i++){glVertexPointer(2,FIXED,0,vertices+i*12);glDrawArrays(TRIANGLES,0,6);}}
 else if(c==3){for(i=0;i<n;i+=4)glDrawArrays(TRIANGLES,(int)i*3,12);}
 else glDrawArrays(TRIANGLES,0,(int)n*3);

}
/* Complete each batch without presentation or framebuffer readback. */
static void complete_batch(void){glFinish();}

#define GLES_FUNCTIONS(X) X(eglGetDisplay) \
    X(eglInitialize) \
    X(eglChooseConfig) \
    X(eglCreateWindowSurface) \
    X(eglCreateContext) \
    X(eglMakeCurrent) \
    X(eglSwapBuffers) \
    X(eglDestroySurface) \
    X(eglDestroyContext) \
    X(eglTerminate) \
    X(glGetString) \
    X(glGetError) \
    X(glFinish) \
    X(glViewport) \
    X(glClearColorx) \
    X(glClear) \
    X(glEnable) \
    X(glDisable) \
    X(glEnableClientState) \
    X(glDisableClientState) \
    X(glVertexPointer) \
    X(glTexCoordPointer) \
    X(glColor4x) \
    X(glDrawArrays) \
    X(glMatrixMode) \
    X(glLoadIdentity) \
    X(glRotatex) \
    X(glGenTextures) \
    X(glBindTexture) \
    X(glDeleteTextures) \
    X(glTexImage2D) \
    X(glTexEnvx) \
    X(glBlendFunc) \
    X(glReadPixels)
