"""The command line of the service."""

import argparse
import logging
import signal
import threading
from pathlib import Path

from .limits import Limits
from .sandbox import Sandbox
from .service import Service
from .template import started_template
from .vm_process import Guest


def main() -> None:
    """Serves requests until SIGINT or SIGTERM."""
    arguments = _parse_arguments()
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    limits = Limits(
        memory_mib=arguments.memory,
        seconds=arguments.seconds,
        output_bytes=arguments.output,
        runs=arguments.runs,
    )
    guest = Guest(kernel=arguments.kernel, image=arguments.image)
    # A signal during the start must remove the template too.
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    try:
        with (
            started_template(
                guest, limits, jail_user=arguments.jail_user, command=[arguments.kiln]
            ) as template,
            Service(
                (arguments.address, arguments.port), Sandbox(template.clone, limits)
            ) as service,
        ):
            _serve_until_signal(service)
    except KeyboardInterrupt:
        logging.info("interrupted during the start")


def _serve_until_signal(service: Service) -> None:
    """Accepts requests until a signal. The caller then waits for those in progress."""
    ended = threading.Event()
    for number in (signal.SIGINT, signal.SIGTERM):
        signal.signal(number, lambda *_: ended.set())
    thread = threading.Thread(target=service.serve_forever)
    thread.start()
    address, port = service.server_address[:2]
    logging.info("listening on http://%s:%s", address, port)
    ended.wait()
    logging.info("waiting for the programs in progress")
    service.shutdown()
    thread.join()


def _parse_arguments() -> argparse.Namespace:
    defaults = Limits()
    parser = argparse.ArgumentParser(
        prog="code_sandbox", description="Runs untrusted programs, each in a VM of its own."
    )
    parser.add_argument("--kernel", type=Path, required=True, help="the guest kernel")
    parser.add_argument("--image", type=Path, required=True, help="the root file system")
    parser.add_argument("--address", default="127.0.0.1", help="the address to listen on")
    parser.add_argument("--port", type=int, default=8000, help="the TCP port to listen on")
    parser.add_argument(
        "--memory", type=int, default=defaults.memory_mib, help="the memory of a VM in MiB"
    )
    parser.add_argument(
        "--seconds", type=float, default=defaults.seconds, help="the time limit for a program"
    )
    parser.add_argument(
        "--output", type=int, default=defaults.output_bytes, help="the output limit in bytes"
    )
    parser.add_argument(
        "--runs", type=int, default=defaults.runs, help="the number of programs at the same time"
    )
    parser.add_argument(
        "--jail-user", type=int, help="run the VMs in a jail with this user ID, which needs root"
    )
    parser.add_argument("--kiln", default="kiln", help="the program kiln")
    return parser.parse_args()


if __name__ == "__main__":
    main()
