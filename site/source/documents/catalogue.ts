//! The published documents, in the order of the navigation.
//!
//! This list is the only place that decides which file of the repository becomes a page. The build
//! fails if a file in it is missing. Do not replace it with a pattern: `docs/` also contains files
//! that must not be published.

import { readdirSync } from "node:fs";
import { join } from "node:path";
import { REPOSITORY_DIRECTORY } from "../repository.ts";
import { PUBLISHED_DECISIONS } from "./inclusion.ts";

/** A page of the documentation. */
export interface DocumentPage {
  /** The file, relative to the root of the repository. */
  source: string;
  /** The address, relative to the root of the site, with a trailing slash. */
  path: string;
  /** The name in the navigation. */
  label: string;
  /** The title, if it is not the first heading of the file. */
  title?: string;
  /** The only sections of the file that the page contains, by their headings. */
  only?: readonly string[];
}

/** A group of pages in the navigation. */
export interface NavigationGroup {
  title: string;
  pages: readonly DocumentPage[];
}

/** A post of the blog. */
export interface Post extends DocumentPage {
  /** One or two sentences for the list of the posts and for previews. */
  summary: string;
  /** The day of the publication, as `2026-12-31`. */
  date: string;
  /** The drawing below the title. */
  drawing?: "fork";
}

/** The path of the index of the documentation. */
export const DOCUMENTATION_PATH = "docs/";

/** The path of the list of decision records. */
export const DECISIONS_PATH = "docs/decisions/";

/** The path of the list of releases. */
export const RELEASES_PATH = "docs/releases/";

/** The path of the blog. */
export const BLOG_PATH = "blog/";

/** The path of the feed with the posts. */
export const FEED_PATH = "blog/feed.xml";

/** The path of the reference of API requests, which comes from the OpenAPI document. */
export const API_REFERENCE_PATH = "docs/api-reference/";

/** The path of the reference of all spec fields, which comes from the JSON Schema. */
export const SPEC_FIELDS_PATH = "docs/spec-fields/";

/** The path of the quick start, which is a part of the README. */
export const QUICK_START_PATH = "docs/quick-start/";

/** The index of the documentation. */
export const INDEX: DocumentPage = document("README.md", "", "Overview");

/**
 * The groups of the navigation, in the order in which a reader can go through them. The tables of
 * `docs/README.md` have the same groups and pages, and a test compares both.
 */
export const NAVIGATION: readonly NavigationGroup[] = [
  {
    title: "Getting started",
    pages: [
      INDEX,
      part("README.md", QUICK_START_PATH, "Quick start", ["Quick start"]),
      part("README.md", "docs/installation/", "Installation", ["Install"]),
      document("macos.md", "macos", "VMs on a Mac"),
      document("concepts.md", "concepts", "Concepts"),
      document("cookbook.md", "cookbook", "Cookbook"),
      document(
        "firecracker-and-cloud-hypervisor.md",
        "firecracker-and-cloud-hypervisor",
        "Transition from other VMMs",
      ),
    ],
  },
  {
    title: "Virtual machines",
    pages: [
      document("oci-images.md", "container-images", "Container images"),
      document("guest-distributions.md", "guest-distributions", "Guest distributions"),
      document("firmware.md", "firmware", "UEFI firmware"),
      document("guest-agent.md", "guest-agent", "Guest agent"),
      document("disks.md", "disks", "Disks"),
      document("networks.md", "networks", "Networks"),
      document("shared-directories.md", "shared-directories", "Shared directories"),
      document("vsock.md", "vsock", "vsock"),
      document("console.md", "console", "Console"),
      document("metadata.md", "metadata", "Metadata"),
      document("pmem.md", "pmem", "pmem devices"),
      document("vhost-user.md", "vhost-user", "vhost-user devices"),
      document("pci-passthrough.md", "pci-passthrough", "PCI passthrough"),
      document("memory.md", "memory", "Memory"),
      document("hotplug.md", "hotplug", "Hotplug"),
      document("cpu-profiles.md", "cpu-profiles", "CPU profiles"),
      document("nested-virtualization.md", "nested-virtualization", "Nested virtualization"),
      document("snapshots.md", "snapshots", "Snapshots"),
      document("forks.md", "forks", "Forks"),
      document("migration.md", "migration", "Live migration"),
    ],
  },
  {
    title: "Operation",
    pages: [
      document("operations.md", "operations", "Host operation"),
      document("deadlines.md", "deadlines", "Deadlines"),
      document("remote-access.md", "remote-access", "Remote access"),
      document("versions-and-support.md", "versions-and-support", "Versions and support"),
      { source: "docs/releases", path: RELEASES_PATH, label: "Release notes" },
      document("roadmap.md", "roadmap", "Roadmap"),
      document("threat-model.md", "threat-model", "Threat model"),
      document("jail.md", "jail", "Jail"),
      document("verifying-releases.md", "verifying-releases", "Verifying a release"),
      document("metrics.md", "metrics", "Metrics"),
      document("monitoring.md", "monitoring", "Monitoring"),
      document("tracing.md", "tracing", "Traces and logs"),
      document("crash-dumps.md", "crash-dumps", "Crash dumps"),
      document("debugging.md", "debugging", "Kernel debugging"),
    ],
  },
  {
    title: "Reference",
    pages: [
      part("docs/INTERFACE.md", "docs/spec/", "VM spec", ["The spec"]),
      { source: "docs/vm.schema.json", path: SPEC_FIELDS_PATH, label: "Spec fields" },
      part("docs/INTERFACE.md", "docs/command-line/", "Command line", ["The command line"]),
      document("commands.md", "commands", "Commands"),
      document("errors.md", "errors", "Error codes"),
      part("docs/INTERFACE.md", "docs/runtime-directory/", "Runtime directory", ["Files"]),
      document("snapshot-format.md", "snapshot-format", "Snapshot format"),
      document("overlay-format.md", "overlay-format", "Overlay format"),
    ],
  },
  {
    title: "API and SDKs",
    pages: [
      document("api.md", "api", "API guide"),
      { source: "docs/openapi.json", path: API_REFERENCE_PATH, label: "API requests" },
      part("docs/INTERFACE.md", "docs/api-semantics/", "API semantics", ["The API", "Errors"]),
      document("sdk/README.md", "sdk", "SDK guide"),
      document("sdk/go.md", "sdk/go", "Go"),
      document("sdk/python.md", "sdk/python", "Python"),
      document("sdk/typescript.md", "sdk/typescript", "TypeScript"),
      document("memory-server-protocol.md", "memory-server-protocol", "Memory server"),
      document("disk-server-protocol.md", "disk-server-protocol", "Disk server"),
    ],
  },
  {
    title: "Internals",
    pages: [
      document("codebase.md", "codebase", "Codebase guide"),
      document("ARCHITECTURE.md", "architecture", "Architecture"),
      document("writing-a-device.md", "writing-a-device", "Writing a device"),
      { source: "docs/decisions", path: DECISIONS_PATH, label: "Decision records" },
      document("BENCHMARKS.md", "benchmarks", "Benchmarks"),
      document("benchmarks/aws-intel.md", "benchmarks/intel", "Results on Intel"),
      document("benchmarks/aws-amd.md", "benchmarks/amd", "Results on AMD"),
      document("benchmarks/aws-arm.md", "benchmarks/graviton3", "Results on Graviton3"),
      document("FEATURES.md", "features", "Feature comparison"),
      document("DX-COMPARISON.md", "developer-experience", "Command comparison"),
      document("test-coverage.md", "test-coverage", "Test coverage"),
    ],
  },
];

/** The pages of the navigation, in their order. */
export const PAGES: readonly DocumentPage[] = NAVIGATION.flatMap(({ pages }) => pages);

/** The release notes, from the latest release to the first one. */
export const RELEASE_NOTES: readonly DocumentPage[] = [
  releaseNotes("1.0.1", "1.0.1", "Kiln 1.0.1"),
  releaseNotes("1.0.0", "1.0.0", "Kiln 1.0.0"),
];

/** The published decision records, in the order of their numbers. */
export const DECISIONS: readonly DocumentPage[] = findDecisions();

/** The files that the site serves as they are, by their paths in the repository. */
export const RAW_FILES: ReadonlyMap<string, string> = new Map([
  ["docs/openapi.json", "docs/openapi.json"],
  ["docs/vm.schema.json", "docs/vm.schema.json"],
]);

/** Returns whether a page is written in Markdown, and not generated from something else. */
export function isMarkdown(page: DocumentPage): boolean {
  return page.source.endsWith(".md");
}

function releaseNotes(name: string, label: string, title: string): DocumentPage {
  return { source: `docs/releases/${name}.md`, path: `${RELEASES_PATH}${name}/`, label, title };
}

/** The posts of the blog, the newest first. */
export const POSTS: readonly Post[] = [
  {
    source: "docs/blog/fork-of-a-running-vm.md",
    path: "blog/fork-of-a-running-vm/",
    label: "fork() of a running VM",
    summary:
      "KVM refuses the VM, the guest loses its extended page tables, and the second fork is 20 times slower. A trace of a fork, with two C programs to try.",
    date: "2026-12-28",
    drawing: "fork",
  },
];

function document(file: string, path: string, label: string): DocumentPage {
  return { source: `docs/${file}`, path: path === "" ? "docs/" : `docs/${path}/`, label };
}

/** A page with some sections of a file. The first one gives the page its place in the outline. */
function part(source: string, path: string, label: string, only: readonly string[]): DocumentPage {
  return { source, path, label, title: label, only };
}

function findDecisions(): DocumentPage[] {
  const files = readdirSync(join(REPOSITORY_DIRECTORY, "docs/decisions"));
  return PUBLISHED_DECISIONS.map((number) => {
    const label = String(number).padStart(4, "0");
    const file = files.find((name) => name.startsWith(`${label}-`));
    if (file === undefined) throw new Error(`docs/decisions has no record ${label}`);
    return { source: `docs/decisions/${file}`, path: `${DECISIONS_PATH}${label}/`, label };
  });
}
