#ifndef HARDWARE_PROFILE_H
#define HARDWARE_PROFILE_H
#include "imports.h"
typedef unsigned int U32;
typedef unsigned short W16;
typedef U32 (*Workload)(U32);
void measure(const char *id, const char *unit, U32 work, Workload run, U32 arg);
U32 profile_cancelled(void);
void metadata(const char *key, U32 value);
void profile_info(const char *key, const char *value);
void profile_error(const char *reason);
void profile_integer(void);
void profile_floating(void);
void profile_memory(void);
void profile_graphics(U32 window);
void profile_run(U32 window);
#endif
