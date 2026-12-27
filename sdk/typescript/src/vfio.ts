/** Finds the files for the PCI devices of the host. */

import { access, readdir, readlink } from "node:fs/promises";
import { basename, join } from "node:path";

/** The paths of the files for a PCI device of the host. */
export interface VfioFiles {
  /** The file of the device, or that of its IOMMU group. */
  readonly device: string;
  /** The file for the memory that the device can access. */
  readonly memory: string;
  /** The number of the IOMMU group, if `device` is the file of the group. */
  readonly group?: number;
}

/**
 * Finds the files for the device at this PCI address.
 *
 * VFIO has two interfaces: the newer one has a file for each device, and the older one has a file for
 * each IOMMU group. The newer one takes precedence, as in Kiln itself. The directory `root` contains
 * `sys` and `dev`.
 */
export async function findVfioFiles(given: string, root = "/"): Promise<VfioFiles> {
  const address = given.split(":").length === 2 ? `0000:${given}` : given;
  const directory = join(root, "sys/bus/pci/devices", address);
  if (!(await exists(directory))) {
    throw new Error(`the host has no PCI device ${address}`);
  }
  const [name] = await readdir(join(directory, "vfio-dev")).catch(() => []);
  if (name === undefined && (await targetOf(join(directory, "driver"))) !== "vfio-pci") {
    throw new Error(`the PCI device ${address} is not bound to vfio-pci`);
  }
  if (name !== undefined) {
    const device = join(root, "dev/vfio/devices", name);
    const memory = join(root, "dev/iommu");
    if ((await exists(device)) && (await exists(memory))) {
      return { device, memory };
    }
  }
  const group = await targetOf(join(directory, "iommu_group"));
  if (group === undefined) {
    throw new Error(`the PCI device ${address} has no IOMMU group`);
  }
  const files = join(root, "dev/vfio");
  return { device: join(files, group), memory: join(files, "vfio"), group: Number(group) };
}

async function exists(path: string): Promise<boolean> {
  return access(path).then(
    () => true,
    () => false,
  );
}

/** Returns the file name of the target of a symbolic link, or `undefined` if there is none. */
async function targetOf(link: string): Promise<string | undefined> {
  return readlink(link).then(basename, () => undefined);
}
