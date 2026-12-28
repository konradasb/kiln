/**
 * Open files that a document names as `/dev/fd/N` in place of paths. `/dev/fd/N/NAME` is a file in
 * an open directory.
 */

import type { DiskOverrides, DiskSpec, SavedVm, SpecOverrides, VmSpec } from "./documents.js";
import type { PassedFile } from "./relay.js";

type Path = string | null | undefined;

/** Returns the open files that a spec names, in the order in which Kiln expects them. */
export function filesOfSpec(spec: VmSpec): PassedFile[] {
  return passedFiles([
    ...commonPaths(spec),
    ...(spec.disks ?? []).flatMap(diskPaths),
    ...(spec.networks ?? []).flatMap((network) => [network.tap, network.socket]),
    ...(spec.shares ?? []).map((share) => share.path),
    ...(spec.vhost_user ?? []).map((device) => device.socket),
    ...(spec.pmem ?? []).map((device) => device.path),
  ]);
}

/** Returns the open files that a request for a restore names, in the same order. */
export function filesOfSnapshot(saved: SavedVm): PassedFile[] {
  const overrides = saved.overrides ?? {};
  return passedFiles([
    saved.path,
    ...(saved.parents ?? []),
    ...Object.values(saved.files ?? {}),
    saved.memory?.socket,
    ...commonPaths(overrides),
    ...Object.values(overrides.disks ?? {}).flatMap(diskPaths),
    ...Object.values(overrides.networks ?? {}).flatMap((network) => [network.tap, network.socket]),
    ...Object.values(overrides.shares ?? {}).map((share) => share.path),
    ...Object.values(overrides.vhost_user ?? {}).map((device) => device.socket),
    ...Object.values(overrides.pmem ?? {}).map((device) => device.path),
  ]);
}

/** Returns the paths that a spec and its overrides have in the same place. */
function commonPaths({ boot, serial, vsock }: VmSpec | SpecOverrides): Path[] {
  const hostPorts = Object.values(vsock?.host_ports ?? {});
  return [boot?.kernel, boot?.firmware, boot?.initramfs, serial?.path, vsock?.socket, ...hostPorts];
}

function diskPaths(disk: DiskSpec | DiskOverrides): Path[] {
  return [disk.path, disk.overlay, disk.temporary_overlay, ...(disk.layers ?? [])];
}

/** Returns each descriptor among the paths once, in ascending order. */
function passedFiles(paths: readonly Path[]): PassedFile[] {
  const descriptors = new Set<number>();
  for (const path of paths) {
    const match = /^\/dev\/fd\/(0|[1-9][0-9]*)(?:\/|$)/.exec(path ?? "");
    if (match !== null) {
      descriptors.add(Number(match[1]));
    }
  }
  return [...descriptors].sort((a, b) => a - b).map((descriptor) => ({ descriptor }));
}
