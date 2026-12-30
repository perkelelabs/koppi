// Runs a command as the first process of a virtual machine whose files are those of this container
// (docs/isolation.md): koppi-vm <cpus> <MiB> <socket> <command> [<argument>...]
//
// The machine has no network card, and no TSI, which would lead its sockets through this process. Port 1 of
// vsock leads to <socket>, and that is the only way out.

#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <unistd.h>

#include <libkrun.h>
#include <libkrun_init.h>

extern char **environ;

static bool to_stderr(void *data, KrunStr s)
{
    (void)data;
    fwrite(s.data, 1, s.len, stderr);
    return true;
}

static KrunPushStrVtable writer_table = KRUN_VTABLE(KrunPushStrVtable, .drop = NULL, .push = to_stderr);
static KrunVtableHandle writer = KRUN_TEMP_OBJ(KRUN_PUSH_STR_TYPE_TAG, &writer_table, NULL);
static KrunInitPushStrVtable init_writer_table = KRUN_VTABLE(KrunInitPushStrVtable, .drop = NULL, .push = to_stderr);
static KrunVtableHandle init_writer = KRUN_TEMP_OBJ(KRUN_INIT_PUSH_STR_TYPE_TAG, &init_writer_table, NULL);

static void check(const char *what, KrunError err)
{
    if (!err)
        return;
    fprintf(stderr, "koppi: the virtual machine: %s: ", what);
    krun_error_message(err, &writer);
    fputc('\n', stderr);
    exit(125);
}

int main(int argc, char **argv)
{
    if (argc < 5) {
        fprintf(stderr, "koppi-vm <cpus> <MiB> <socket> <command> [<argument>...]\n");
        return 2;
    }
    int kvm = open("/dev/kvm", O_RDWR | O_CLOEXEC);
    if (kvm < 0) {
        perror("koppi: /dev/kvm");
        fprintf(stderr, "koppi: this koppi needs a virtual machine: run substrate/kvm.sh of koppi on the host\n");
        return 125;
    }
    close(kvm);
    KrunError err = NULL;
    krun_init_log(STDERR_FILENO, KRUN_LOG_LEVEL_ERROR, KRUN_LOG_STYLE_AUTO, 0, &err);
    check("the log", err);

    KrunFsOverlay overlay = krun_fs_overlay_new();
    KrunPayload payload = krun_payload_load_krunfw(&err);
    check("the kernel", err);

    KrunInitBuilder init = krun_init_config_builder();
    for (int i = 4; i < argc; i++)
        krun_init_builder_arg(init, KRUN_STR(argv[i]));
    for (char **each = environ; *each; each++)
        krun_init_builder_env_var(init, KRUN_STR(*each));
    char *dir = getcwd(NULL, 0);
    krun_init_builder_workdir(init, KRUN_PATH(dir ? dir : "/"));
    char host[256] = "koppi";
    gethostname(host, sizeof host - 1);
    krun_init_builder_hostname(init, KRUN_STR((const char *)&host[0]));
    krun_init_builder_rlimit(init, KRUN_INIT_RESOURCE_NOFILE, 65536, 524288);
    // `koppi inside` guards the log, and nothing in a machine can kill or debug its first process.
    krun_init_builder_workload_as_pid1(init, true);
    // It must live as long as the machine.
    KrunInitConfig config = krun_init_builder_build(init);
    KrunInitError init_err = NULL;
    krun_init_config_apply(config, overlay, payload, &init_err);
    if (init_err) {
        fprintf(stderr, "koppi: the first process: ");
        krun_init_error_message(init_err, &init_writer);
        fputc('\n', stderr);
        return 125;
    }

    KrunDeviceManager devices = krun_mmio_device_manager_new();
    KrunConsoleBuilder consoles = krun_console_device_builder();
    krun_console_builder_add_default_console(consoles, STDIN_FILENO, STDOUT_FILENO, STDERR_FILENO, &err);
    check("the console", err);
    KrunConsoleDevice console = krun_console_builder_build(consoles, &err);
    check("the console", err);
    krun_device_manager_add(devices, console);

    // Each open file of the machine is one of this process.
    struct rlimit files;
    getrlimit(RLIMIT_NOFILE, &files);
    files.rlim_cur = files.rlim_max;
    setrlimit(RLIMIT_NOFILE, &files);
    KrunFsDevice root = krun_fs_device_new(KRUN_STR("/dev/root"), KRUN_PATH("/"), &err);
    check("the files", err);
    krun_fs_device_set_overlay(root, overlay);
    krun_device_manager_add(devices, root);

    KrunVsockDevice vsock = krun_vsock_device_new(3, 0, &err);
    check("vsock", err);
    krun_vsock_device_add_unix_port(vsock, 1, KRUN_PATH(argv[3]), false);
    krun_vsock_device_set_proxy_limit(vsock, 1024);
    krun_device_manager_add(devices, vsock);

    KrunRngDevice rng = krun_rng_device_new(&err);
    check("random numbers", err);
    krun_device_manager_add(devices, rng);
    // Gives the memory back that the machine does not use.
    KrunBalloonDevice balloon = krun_balloon_device_new(&err);
    check("the memory", err);
    krun_device_manager_add(devices, balloon);

    KrunVmmBuilder builder = krun_vmm_builder_new();
    krun_vmm_builder_vcpus(builder, (uint8_t)atoi(argv[1]), &err);
    check("the processors", err);
    krun_vmm_builder_ram_mib(builder, (uint32_t)atoi(argv[2]), &err);
    check("the memory", err);
    krun_vmm_builder_payload(builder, payload);
    krun_vmm_builder_devices(builder, devices);
    // When the first process dies without a word, the kernel stops.
    krun_vmm_builder_reset_exit_code(builder, 125);
    KrunVmm vmm = krun_vmm_builder_build(builder, &err);
    check("the start", err);
    krun_vmm_run_and_exit(vmm, &err);
    check("the run", err);
    return 125;
}
