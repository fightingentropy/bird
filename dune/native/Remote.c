#include <errno.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

// Test the same configured destination as the old local launcher. After choosing
// a route, never retry a command. Some commands can have side effects.
uint8_t bird_lan(void) {
    char *args[] = {"/usr/bin/nc", "-z", "-G", "3", "m4mini.local", "22", NULL};
    posix_spawn_file_actions_t io;
    if (posix_spawn_file_actions_init(&io)) return 0;
    pid_t probe;
    int rc = posix_spawn_file_actions_addopen(&io, STDIN_FILENO, "/dev/null", O_RDONLY, 0);
    if (!rc) rc = posix_spawn_file_actions_addopen(&io, STDOUT_FILENO, "/dev/null", O_WRONLY, 0);
    if (!rc) rc = posix_spawn_file_actions_adddup2(&io, STDOUT_FILENO, STDERR_FILENO);
    if (!rc) rc = posix_spawn(&probe, args[0], &io, NULL, args, environ);
    posix_spawn_file_actions_destroy(&io);
    if (rc) return 0;
    int status;
    while (waitpid(probe, &status, 0)<0) if (errno!=EINTR) return 0;
    return WIFEXITED(status) && WEXITSTATUS(status)==0;
}

uint8_t bird_exec(uint8_t local, const uint8_t *text, uintptr_t size) {
    if (!text || !size || memchr(text, 0, size)) return 64;
    char *command = strndup((const char *)text, size);
    if (!command) return 71;
    const char *host = local ? "m4mini" : "m4mini-ts";
    execl("/usr/bin/ssh", "ssh", "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15",
          "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4", host, command, (char *)NULL);
    perror("bird: ssh");
    free(command);
    return 255;
}
