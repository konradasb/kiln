// Times fork() for 512 MiB of memory in huge pages. Build: cc -O2 -o hugefork hugefork.c
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define SIZE (512UL << 20)
#define HUGE (2UL << 20)

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

// Forks, and optionally writes to `written` bytes while the child shares the memory.
static double fork_once(char *memory, size_t written) {
    int gate[2];
    if (pipe(gate) != 0) _exit(1);
    double start = now();
    if (fork() == 0) {
        close(gate[1]);
        _exit(read(gate[0], &(char){0}, 1));
    }
    double time = now() - start;
    for (size_t at = 0; at < written; at += 4096) memory[at]++;
    close(gate[1]);
    close(gate[0]);
    wait(NULL);
    return time;
}

int main(void) {
    char *memory = mmap(NULL, SIZE + HUGE, PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memory = (char *)(((unsigned long)memory + HUGE - 1) & -HUGE);
    madvise(memory, SIZE, MADV_HUGEPAGE);
    memset(memory, 1, SIZE);
    printf("first fork:                    %6.2f ms\n", fork_once(memory, SIZE));
    printf("after the parent wrote to all: %6.2f ms\n", fork_once(memory, 0));
    // The last fork made all entries read-only, and Linux collapses no range without a writable one.
    for (size_t at = 0; at < SIZE; at += HUGE) memory[at]++;
    if (madvise(memory, SIZE, 25 /* MADV_COLLAPSE */) != 0) perror("MADV_COLLAPSE");
    printf("after MADV_COLLAPSE:           %6.2f ms\n", fork_once(memory, 0));
}
