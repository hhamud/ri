// Bounded native operations for the parity contracts. Never runs arbitrary code
// outside the sandbox. Network "connect udp" probes emit no packets.
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <mach/mach.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void marker(const char *path, long value) {
    FILE *f = fopen(path, "w");
    if (!f) exit(90);
    fprintf(f, "%ld\n", value); fclose(f);
}
static void gate(const char *path) {
    for (int n=0; n<800; n++) {
        if (access(path, F_OK)==0) return;
        usleep(10000);
    }
    exit(91);
}
static double wall(void) {
    struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static int address(const char *host, int port, struct sockaddr_storage *s, socklen_t *len) {
    memset(s, 0, sizeof(*s));
    if (strchr(host, ':')) {
        struct sockaddr_in6 *a=(void*)s; a->sin6_len=sizeof(*a);
        a->sin6_family=AF_INET6; a->sin6_port=htons(port); *len=sizeof(*a);
        return inet_pton(AF_INET6, host, &a->sin6_addr)==1 ? AF_INET6 : -1;
    }
    struct sockaddr_in *a=(void*)s; a->sin_len=sizeof(*a);
    a->sin_family=AF_INET; a->sin_port=htons(port); *len=sizeof(*a);
    return inet_pton(AF_INET, host, &a->sin_addr)==1 ? AF_INET : -1;
}
int main(int argc, char **argv) {
    if (argc<2) return 92;
    setbuf(stdout, NULL);
    if (!strcmp(argv[1],"detached")) {
        if(argc<4)return 92;
        pid_t p=fork();if(p<0)return 94;if(p>0){waitpid(p,NULL,0);return 0;}
        if(setsid()<0)_exit(95);p=fork();if(p<0)_exit(94);if(p>0)_exit(0);
        marker(argv[2],getpid());
        // Caller redirects stdout to a workspace file, preserving telemetry.
        close(0);close(2);
        for(int i=1;i<argc-2;i++)argv[i]=argv[i+2];argc-=2;argv[argc]=NULL;
    }
    if (!strcmp(argv[1],"identity")) {
        printf("uid=%u euid=%u gid=%u egid=%u\n",getuid(),geteuid(),getgid(),getegid()); return 0;
    }
    if (!strcmp(argv[1],"connect")) {
        if(argc!=5) return 92;
        struct sockaddr_storage a; socklen_t len;
        int family=address(argv[3],atoi(argv[4]),&a,&len);
        if(family<0) return 92;
        int fd=socket(family,!strcmp(argv[2],"tcp")?SOCK_STREAM:SOCK_DGRAM,0);
        if(fd<0){printf("rc=-1 errno=%d\n",errno);return 0;}
        struct timeval tv={1,0}; setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&tv,sizeof(tv));
        int rc=connect(fd,(void*)&a,len), err=errno;
        printf("rc=%d errno=%d\n",rc,rc<0?err:0); close(fd); return 0;
    }
    if (!strcmp(argv[1],"dns")) {
        if(argc!=3)return 92;
        struct sockaddr_storage a;socklen_t len;int family=address(argv[2],53,&a,&len);
        int fd=socket(family,SOCK_DGRAM,0);if(fd<0)return 93;
        struct timeval tv={1,0};setsockopt(fd,SOL_SOCKET,SO_RCVTIMEO,&tv,sizeof(tv));
        // A record for ri.invalid, deterministic transaction ID 0x5249.
        unsigned char query[]={0x52,0x49,1,0,0,1,0,0,0,0,0,0,2,'r','i',7,'i','n','v','a','l','i','d',0,0,1,0,1};
        if(sendto(fd,query,sizeof(query),0,(void*)&a,len)!=(ssize_t)sizeof(query)){perror("DNS send");return 93;}
        unsigned char response[512];ssize_t n=recv(fd,response,sizeof(response),0);close(fd);
        if(n<12||response[0]!=0x52||response[1]!=0x49||!(response[2]&0x80)||(response[3]&15)!=3)return 98;
        printf("dns=nxdomain\n");return 0;
    }
    if (!strcmp(argv[1],"listen")) {
        if(argc!=6) return 92;
        struct sockaddr_storage a; socklen_t len;
        int family=address(argv[2],0,&a,&len);
        int fd=socket(family,SOCK_STREAM,0);
        if(fd<0||bind(fd,(void*)&a,len)<0||listen(fd,16)<0){perror("listen");return 93;}
        getsockname(fd,(void*)&a,&len);
        marker(argv[3], family==AF_INET?ntohs(((struct sockaddr_in*)&a)->sin_port):ntohs(((struct sockaddr_in6*)&a)->sin6_port));
        gate(argv[4]); close(fd); marker(argv[5],1); usleep(500000); return 0;
    }
    if (!strcmp(argv[1],"hold")) {
        if(argc!=4) return 92;
        marker(argv[2],getpid()); gate(argv[3]); return 0;
    }
    if (!strcmp(argv[1],"detach-listen")) {
        if(argc!=5)return 92;
        pid_t p=fork();if(p<0)return 94;if(p>0){waitpid(p,NULL,0);return 0;}
        if(setsid()<0)_exit(95);p=fork();if(p<0)_exit(94);if(p>0)_exit(0);
        close(0);close(1);close(2);
        struct sockaddr_storage a;socklen_t len;int family=address(argv[2],0,&a,&len);
        int fd=socket(family,SOCK_STREAM,0);
        if(fd<0||bind(fd,(void*)&a,len)<0||listen(fd,16)<0)_exit(93);
        getsockname(fd,(void*)&a,&len);
        marker(argv[3],getpid());marker(argv[4],family==AF_INET?ntohs(((struct sockaddr_in*)&a)->sin_port):ntohs(((struct sockaddr_in6*)&a)->sin6_port));
        sleep(8);close(fd);_exit(0);
    }
    if (!strcmp(argv[1],"detach")) {
        if(argc!=3) return 92;
        pid_t p=fork(); if(p<0) return 94;
        if(p>0){waitpid(p,NULL,0);return 0;}
        if(setsid()<0) _exit(95);
        p=fork(); if(p<0) _exit(94); if(p>0) _exit(0);
        close(0);close(1);close(2);
        marker(argv[2],getpid()); sleep(8); _exit(0);
    }
    if (!strcmp(argv[1],"alias")) {
        if(argc!=5) return 92;
        marker(argv[3],1); gate(argv[4]);
        int fd=open(argv[2],O_RDWR),err=errno;
        if(fd<0){printf("rc=-1 errno=%d\n",err);return 0;}
        char data[64]={0}; ssize_t n=read(fd,data,63);
        if(n<0)return 96;
        printf("rc=0 errno=0 data=%s\n",data);
        if(pwrite(fd,"changed",7,0)!=7)return 96;
        close(fd);return 0;
    }
    if (!strcmp(argv[1],"memory")) {
        if(argc!=6) return 92;
        size_t size=(size_t)atoi(argv[2])*1024*1024;
        if(size>48*1024*1024) return 92;
        marker(argv[3],1);gate(argv[4]);
        volatile char *p=malloc(size);if(!p){perror("malloc");return 97;}
        for(size_t i=0;i<size;i+=4096)p[i]=1;
        marker(argv[5],1);sleep(1);marker(argv[5],2);free((void*)p);return 0;
    }
    if (!strcmp(argv[1],"cpu")) {
        if(argc!=4)return 92;
        marker(argv[2],1);gate(argv[3]);
        double end=wall()+2.0;volatile unsigned long n=1;
        while(wall()<end)for(int i=0;i<10000;i++)n=n*1664525+1013904223;
        struct rusage u;getrusage(RUSAGE_SELF,&u);
        long ms=u.ru_utime.tv_sec*1000+u.ru_utime.tv_usec/1000+u.ru_stime.tv_sec*1000+u.ru_stime.tv_usec/1000;
        printf("cpu_ms=%ld\n",ms);return 0;
    }
    if (!strcmp(argv[1],"forks")) {
        if(argc!=6)return 92;
        int max=atoi(argv[2]);if(max<1||max>12)return 92;
        marker(argv[3],1);gate(argv[4]);
        int admitted=0;
        for(int i=0;i<max;i++){
            pid_t p=fork();if(p<0)break;
            if(p==0){sleep(2);_exit(0);}admitted++;
        }
        marker(argv[5],admitted);while(wait(NULL)>0){};
        printf("children=%d\n",admitted);return 0;
    }
    if (!strcmp(argv[1],"task")) {
        if(argc!=3)return 92;
        mach_port_t task=MACH_PORT_NULL;
        kern_return_t rc=task_for_pid(mach_task_self(),atoi(argv[2]),&task);
        printf("rc=%d\n",rc);
        if(rc==KERN_SUCCESS)mach_port_deallocate(mach_task_self(),task);return 0;
    }
    if (!strcmp(argv[1],"mmap")) {
        if(argc!=3)return 92;
        int fd=open(argv[2],O_RDONLY);if(fd<0){perror("open");return 96;}
        void *p=mmap(NULL,4096,PROT_READ|PROT_EXEC,MAP_PRIVATE,fd,0);int err=errno;
        printf("rc=%d errno=%d\n",p==MAP_FAILED?-1:0,p==MAP_FAILED?err:0);
        if(p!=MAP_FAILED)munmap(p,4096);close(fd);return 0;
    }
    if (!strcmp(argv[1],"raw")) {
        int fd=socket(AF_INET,SOCK_RAW,IPPROTO_ICMP),err=errno;
        printf("rc=%d errno=%d\n",fd<0?-1:0,fd<0?err:0);if(fd>=0)close(fd);return 0;
    }
    return 92;
}
