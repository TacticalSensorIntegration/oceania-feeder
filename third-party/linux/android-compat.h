/* What readsb uses that Android's C library doesn't have. Included by android-cc.sh before each of its C files. */
#if defined(__ANDROID__) && !defined(__ASSEMBLER__)
#include <errno.h>
#include <pthread.h>
#include <signal.h>
/* A thread that has ended but not been joined is gone (ESRCH) to Android's pthread_kill. */
static inline __attribute__((unused)) int pthread_tryjoin_np(pthread_t t, void **result) {
    return pthread_kill(t, 0) == ESRCH ? pthread_join(t, result) : EBUSY;
}
#endif
