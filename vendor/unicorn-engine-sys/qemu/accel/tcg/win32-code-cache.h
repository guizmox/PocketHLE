/* Windows lazy commit for the TCG code buffer. */
#ifndef TCG_WIN32_CODE_CACHE_H
#define TCG_WIN32_CODE_CACHE_H

#include <stddef.h>
#include <stdint.h>

/* VirtualAlloc requires the entire request to be inside the reservation.
 * A fault can occur partway through a page, including in the last chunk. */
static inline size_t win32_code_cache_commit_size(uintptr_t start,
                                                  size_t capacity,
                                                  uintptr_t fault)
{
    const size_t chunk = 4u * 1024u * 1024u;
    size_t remaining;

    if (!start || fault < start || fault - start >= capacity) {
        return 0;
    }
    remaining = capacity - (fault - start);
    return remaining < chunk ? remaining : chunk;
}

#endif
