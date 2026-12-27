// Forks a running KVM guest on x86-64. Build: cc -O2 -o vmfork vmfork.c
#include <err.h>
#include <fcntl.h>
#include <linux/kvm.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define SIZE (512UL << 20)
#define CHECK(call) ({ long r = (long)(call); if (r < 0) err(1, #call); r; })

// loop: inc word [0x2000]; mov ax, [0x2000]; out 0x10, ax; jmp loop
static const unsigned char guest[] = {0xff, 0x06, 0x00, 0x20, 0xa1, 0x00,
                                      0x20, 0xe7, 0x10, 0xeb, 0xf5};

struct vm { int vm, vcpu; struct kvm_run *run; };

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}

static struct vm create(void *memory) {
    int kvm = CHECK(open("/dev/kvm", O_RDWR | O_CLOEXEC));
    struct vm v = {.vm = CHECK(ioctl(kvm, KVM_CREATE_VM, 0))};
    struct kvm_userspace_memory_region region = {
        .memory_size = SIZE, .userspace_addr = (unsigned long)memory};
    CHECK(ioctl(v.vm, KVM_SET_USER_MEMORY_REGION, &region));
    v.vcpu = CHECK(ioctl(v.vm, KVM_CREATE_VCPU, 0));
    v.run = mmap(NULL, CHECK(ioctl(kvm, KVM_GET_VCPU_MMAP_SIZE, 0)),
                 PROT_READ | PROT_WRITE, MAP_SHARED, v.vcpu, 0);
    return v;
}

// Runs the guest until its next OUT instruction, and returns the number that it wrote.
static int next(struct vm *v) {
    CHECK(ioctl(v->vcpu, KVM_RUN, 0));
    return *(unsigned short *)((char *)v->run + v->run->io.data_offset);
}

int main(void) {
    char *memory = mmap(NULL, SIZE + (2 << 20), PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memory = (char *)(((unsigned long)memory + (2 << 20) - 1) & -(2UL << 20));
    madvise(memory, SIZE, MADV_HUGEPAGE);
    memset(memory, 1, SIZE); // the guest has used all of its memory
    memset(memory + 0x2000, 0, 2);
    memcpy(memory + 0x1000, guest, sizeof guest);

    struct vm parent = create(memory);
    struct kvm_sregs sregs;
    CHECK(ioctl(parent.vcpu, KVM_GET_SREGS, &sregs));
    sregs.cs.base = sregs.cs.selector = 0;
    CHECK(ioctl(parent.vcpu, KVM_SET_SREGS, &sregs));
    struct kvm_regs regs = {.rip = 0x1000, .rflags = 2};
    CHECK(ioctl(parent.vcpu, KVM_SET_REGS, &regs));
    while (next(&parent) < 1000);

    // Complete the last OUT, whose instruction pointer KVM has not advanced yet.
    parent.run->immediate_exit = 1;
    ioctl(parent.vcpu, KVM_RUN, 0);
    parent.run->immediate_exit = 0;
    CHECK(ioctl(parent.vcpu, KVM_GET_REGS, &regs));
    CHECK(ioctl(parent.vcpu, KVM_GET_SREGS, &sregs));

    double start = now();
    if (CHECK(fork()) == 0) {
        if (ioctl(parent.vcpu, KVM_RUN, 0) < 0) warn("child, with the VM of the parent");
        struct vm child = create(memory);
        CHECK(ioctl(child.vcpu, KVM_SET_SREGS, &sregs));
        CHECK(ioctl(child.vcpu, KVM_SET_REGS, &regs));
        int first = next(&child);
        double end = now();
        printf("child:  %d after %.2f ms\n", first, end - start);
        return 0;
    }
    double forked = now();
    int first = next(&parent);
    printf("parent: %d, fork() took %.2f ms\n", first, forked - start);
    wait(NULL);
    printf("parent: %d\n", next(&parent));
}
