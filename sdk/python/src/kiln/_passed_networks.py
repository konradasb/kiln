"""Networks of the caller in the request for a VM."""

from collections.abc import Mapping, Sequence

from ._models import NewNetwork, PassedFile
from .forks import ChildNetwork


def pass_networks(
    networks: Mapping[str, ChildNetwork], files: Sequence[int]
) -> tuple[dict[str, NewNetwork], list[int]]:
    """Returns the networks for the request, and all files that are sent with it.

    Kiln expects the files in ascending order of the numbers in the request, which have no other
    meaning. So the files of the networks have the numbers after the highest one in ``files``.
    """
    first = max(files, default=-1) + 1
    added: list[int] = []

    def add(file: int) -> PassedFile:
        added.append(file)
        return PassedFile(fd=first + len(added) - 1)

    passed = {}
    for card, network in networks.items():
        if network.device is None or network.rules is None:
            raise ValueError(
                f"network card {card} requires a network of create_networks with the backend "
                "automatic"
            )
        passed[card] = NewNetwork(
            device=add(network.device),
            other_queues=[add(queue) for queue in network.other_queues],
            mtu=network.mtu or 0,
            tap=network.tap,
            address=network.address,
            rules=add(network.rules),
            ports=list(network.ports),
            vhost=[add(connection) for connection in network.vhost],
        )
    return passed, [*files, *added]
