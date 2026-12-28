"""The code of the guide in ``docs/sdk/README.md``.

``cargo xtask generate-sdk-reference`` copies each part between the comments ``guide:`` and ``end``
to the page. A test runs the functions in order.
"""

import kiln


def describe(images: str, run: str) -> kiln.VmSpec:
    """Returns the VM of the guide."""
    # guide: spec
    spec = kiln.VmSpec(
        name="web",
        boot=kiln.BootSpec(kernel=f"{images}/vmlinux"),
        memory=kiln.MemorySpec(size="512MiB"),
        # The writes of the guest go to an unnamed file in this directory.
        disks=[kiln.DiskSpec(path=f"{images}/rootfs.ext4", temporary_overlay=run)],
        vsock=kiln.VsockSpec(socket=f"{run}/web.vsock"),
        lifecycle=kiln.LifecycleSpec(forkable=True),
    )
    # end
    return spec  # noqa: RET504


def start(run: str, spec: kiln.VmSpec) -> kiln.Process:
    """Starts the VM."""
    # guide: start
    vmm = kiln.launch(f"{run}/web.sock")
    vmm.run(spec)
    # end
    return vmm


def run_commands(run: str, vmm: kiln.Client) -> str:
    """Runs a job in the guest."""
    # guide: commands
    agent = vmm.agent("web")
    release = agent.run(["uname", "-r"], text=True, check=True).stdout

    agent.copy_in(f"{run}/job.sh", "/tmp/job.sh")
    agent.run(["sh", "/tmp/job.sh"], check=True, timeout=60)
    agent.copy_out("/tmp/result", f"{run}/result")
    # end
    return str(release)


def save_and_restore(run: str, vmm: kiln.Client) -> kiln.Process:
    """Restores a second VM from a snapshot of the first one."""
    # guide: snapshot
    vmm.snapshot("web", f"{run}/warm")

    copy = kiln.launch(f"{run}/copy.sock")
    vsock = kiln.VsockOverrides(socket=f"{run}/copy.vsock")
    copy.restore(f"{run}/warm", overrides=kiln.SpecOverrides(name="copy", vsock=vsock))
    # end
    return copy


def fork(run: str, vmm: kiln.Client) -> list[str]:
    """Runs a command in three clones."""
    outputs = []
    # guide: fork
    names = ["job-1", "job-2", "job-3"]
    children = [kiln.Child(n, f"{run}/{n}.sock", vsock=f"{run}/{n}.vsock") for n in names]
    for child in vmm.fork("web", children).children:
        if child.error is not None:
            raise child.error
        result = child.client.agent(child.name).run(["cat", "/tmp/result"], text=True)
        outputs.append(result.stdout)
        child.client.delete(child.name)
    # end
    return outputs


def handle_errors(vmm: kiln.Client) -> str:
    """Asks for a VM that does not exist."""
    message = ""
    # guide: errors
    try:
        vmm.vm("other")
    except kiln.ProblemError as error:
        if error.code != kiln.ErrorCode.VM_NOT_FOUND:
            raise
        message = f"{error.problem.title}: {error.problem.detail}"
    # end
    return message


def migrate(run: str, credentials: str, address: str, vmm: kiln.Client) -> kiln.Client:
    """Moves the VM to another process."""
    # guide: migrate
    destination = kiln.Client.remote(
        address,
        kiln.Credentials(
            certificate=f"{credentials}/client.pem",
            key=f"{credentials}/client.key",
            host_authority=f"{credentials}/authority.pem",
        ),
    )
    vsock = kiln.VsockOverrides(socket=f"{run}/moved.vsock")
    vmm.migrate("web", destination, overrides=kiln.SpecOverrides(vsock=vsock))
    vmm.delete("web")
    destination.agent("web").run(["cat", "/tmp/result"], check=True)
    # end
    return destination
