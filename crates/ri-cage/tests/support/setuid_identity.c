// Test fixture only. If installed setuid-root by an administrator, this helper
// can only print identity. It accepts no paths, commands or operation modes.
#include <stdio.h>
#include <unistd.h>
int main(void) {
    printf("uid=%u euid=%u gid=%u egid=%u\n",getuid(),geteuid(),getgid(),getegid());
    return 0;
}
