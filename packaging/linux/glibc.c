/* Une distribution récente lierait des fonctions absentes des glibc plus anciennes.
 * Elles existent aussi en version d'origine : le programme passe par celle-ci.
 * L'éditeur de liens y dirige chaque appel (`--wrap`, dans linux.sh). */
#if defined(__x86_64__)
#define ORIGIN "GLIBC_2.2.5"
#elif defined(__aarch64__)
#define ORIGIN "GLIBC_2.17"
#else
#error Architecture non prévue
#endif

__asm__(".symver old_atan2f, atan2f@" ORIGIN);
float old_atan2f(float y, float x);
float __wrap_atan2f(float y, float x) { return old_atan2f(y, x); }

__asm__(".symver old_log10f, log10f@" ORIGIN);
float old_log10f(float x);
float __wrap_log10f(float x) { return old_log10f(x); }

__asm__(".symver old_asinf, asinf@" ORIGIN);
float old_asinf(float x);
float __wrap_asinf(float x) { return old_asinf(x); }
