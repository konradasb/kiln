/** New networks in the request for a VM. */

import type { NewAutomaticNetwork } from "./client-options.js";
import type { CreateVm, NetworkSpec } from "./documents.js";
import type { PassedFile } from "./relay.js";

/**
 * Adds networks to the request for a VM. The relay creates them, and completes the document.
 *
 * Kiln expects the files in ascending order of the numbers in the request, which have no other
 * meaning. So the files of the networks have the numbers after the highest descriptor.
 */
export function addNetworks(
  document: CreateVm,
  files: PassedFile[],
  networks: Readonly<Record<string, NewAutomaticNetwork>>,
): void {
  const descriptors = files.map((file) => ("descriptor" in file ? file.descriptor : -1));
  // The relay numbers the files by their position.
  const shift = Math.max(-1, ...descriptors) + 1 - files.length;
  const shifted = ({ fd }: { fd: number }) => ({ fd: fd + shift });
  for (const [id, { queues }] of Object.entries(networks)) {
    const card = document.spec?.networks?.find((network) => network.id === id);
    files.push({
      network: { id, backend: "automatic", queues: queues ?? card?.queues ?? 1 } as NetworkSpec,
      onCreated: (network) => {
        document.networks = {
          ...document.networks,
          [id]: {
            ...network,
            device: shifted(network.device),
            other_queues: (network.other_queues ?? []).map(shifted),
            ...(network.rules ? { rules: shifted(network.rules) } : {}),
          },
        };
      },
    });
  }
}
