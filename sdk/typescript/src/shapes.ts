/**
 * What the client checks of the documents that it receives.
 *
 * Written by `generate.ts` from `docs/openapi.json`. Do not edit.
 */

import type { DocumentShape } from "./checked-document.js";

/** The shapes, by the names of the documents. */
export const SHAPES: Record<string, DocumentShape> = {
  "BalloonSpec": {
    "required": [],
    "fields": {
      "deflate_on_oom": "boolean",
      "free_page_reporting": "boolean",
      "size": "string"
    }
  },
  "BalloonStatus": {
    "required": [
      "size",
      "actual_size"
    ],
    "fields": {
      "actual_size": "string",
      "guest": {
        "nullable": {
          "document": "GuestMemoryUse"
        }
      },
      "size": "string"
    }
  },
  "BootSpec": {
    "required": [],
    "fields": {
      "arguments": {
        "nullable": "string"
      },
      "extra_arguments": {
        "nullable": "string"
      },
      "firmware": {
        "nullable": "string"
      },
      "initramfs": {
        "nullable": "string"
      },
      "kernel": {
        "nullable": "string"
      }
    }
  },
  "CpuProfile": {
    "required": [],
    "fields": {
      "address_bits": {
        "nullable": "integer"
      },
      "architecture": "string",
      "features": {
        "array": "string"
      },
      "level": {
        "nullable": "string"
      },
      "midr": {
        "nullable": "string"
      },
      "signature": {
        "nullable": {
          "document": "CpuSignature"
        }
      },
      "vendor": {
        "nullable": "string"
      },
      "without": {
        "array": "string"
      }
    }
  },
  "CpuSignature": {
    "required": [
      "family",
      "model",
      "stepping"
    ],
    "fields": {
      "family": "integer",
      "model": "integer",
      "stepping": "integer"
    }
  },
  "CpuSpec": {
    "required": [],
    "fields": {
      "count": "integer",
      "hyper_v": "boolean",
      "max": {
        "nullable": "integer"
      },
      "nested_virtualization": "boolean",
      "performance_counters": "boolean",
      "profile": {
        "nullable": {
          "document": "CpuProfile"
        }
      }
    }
  },
  "DeadlineSpec": {
    "required": [],
    "fields": {
      "action": {
        "nullable": "string"
      },
      "after_ms": {
        "nullable": "integer"
      }
    }
  },
  "DiskServerSpec": {
    "required": [
      "image"
    ],
    "fields": {
      "image": "string",
      "on_timeout": "string",
      "timeout_ms": {
        "nullable": "integer"
      }
    }
  },
  "DiskSpec": {
    "required": [
      "path"
    ],
    "fields": {
      "direct_io": "boolean",
      "format": "string",
      "id": {
        "nullable": "string"
      },
      "layer_server": {
        "nullable": {
          "document": "LayerServerSpec"
        }
      },
      "layers": {
        "array": "string"
      },
      "overlay": {
        "nullable": "string"
      },
      "path": "string",
      "queues": "integer",
      "rate_limit": {
        "nullable": {
          "document": "RateLimitSpec"
        }
      },
      "rate_limit_group": {
        "nullable": "string"
      },
      "read_only": "boolean",
      "referenced_files": {
        "array": "string"
      },
      "server": {
        "nullable": {
          "document": "DiskServerSpec"
        }
      },
      "size": "string",
      "temporary_overlay": {
        "nullable": "string"
      }
    }
  },
  "Dump": {
    "required": [],
    "fields": {
      "kernel": {
        "nullable": "string"
      }
    }
  },
  "Event": {
    "required": [
      "id",
      "time"
    ],
    "fields": {
      "id": "integer",
      "time": "string"
    },
    "variants": {
      "created": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "started": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "paused": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "resumed": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "memory-restored": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "memory-resized": {
        "required": [
          "type",
          "size"
        ],
        "fields": {
          "size": "string",
          "type": "string"
        }
      },
      "vcpus-resized": {
        "required": [
          "type",
          "count"
        ],
        "fields": {
          "count": "integer",
          "type": "string"
        }
      },
      "snapshot-progress": {
        "required": [
          "type",
          "snapshot",
          "written",
          "size"
        ],
        "fields": {
          "size": "string",
          "snapshot": "string",
          "type": "string",
          "written": "string"
        }
      },
      "disk-added": {
        "required": [
          "type",
          "disk"
        ],
        "fields": {
          "disk": "string",
          "type": "string"
        }
      },
      "disk-removed": {
        "required": [
          "type",
          "disk"
        ],
        "fields": {
          "disk": "string",
          "type": "string"
        }
      },
      "network-added": {
        "required": [
          "type",
          "network"
        ],
        "fields": {
          "network": "string",
          "type": "string"
        }
      },
      "network-removed": {
        "required": [
          "type",
          "network"
        ],
        "fields": {
          "network": "string",
          "type": "string"
        }
      },
      "share-added": {
        "required": [
          "type",
          "share"
        ],
        "fields": {
          "share": "string",
          "type": "string"
        }
      },
      "share-removed": {
        "required": [
          "type",
          "share"
        ],
        "fields": {
          "share": "string",
          "type": "string"
        }
      },
      "vhost-user-added": {
        "required": [
          "type",
          "vhost_user"
        ],
        "fields": {
          "type": "string",
          "vhost_user": "string"
        }
      },
      "vhost-user-removed": {
        "required": [
          "type",
          "vhost_user"
        ],
        "fields": {
          "type": "string",
          "vhost_user": "string"
        }
      },
      "pmem-added": {
        "required": [
          "type",
          "pmem"
        ],
        "fields": {
          "pmem": "string",
          "type": "string"
        }
      },
      "pmem-removed": {
        "required": [
          "type",
          "pmem"
        ],
        "fields": {
          "pmem": "string",
          "type": "string"
        }
      },
      "host-device-added": {
        "required": [
          "type",
          "host_device"
        ],
        "fields": {
          "host_device": "string",
          "type": "string"
        }
      },
      "host-device-removed": {
        "required": [
          "type",
          "host_device"
        ],
        "fields": {
          "host_device": "string",
          "type": "string"
        }
      },
      "shutdown-requested": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "panicked": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "rebooted": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "deadline-passed": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      },
      "stopped": {
        "required": [
          "type",
          "stop"
        ],
        "fields": {
          "stop": {
            "document": "Stop"
          },
          "type": "string"
        }
      },
      "missed": {
        "required": [
          "type"
        ],
        "fields": {
          "type": "string"
        }
      }
    }
  },
  "ForkedChild": {
    "required": [
      "name"
    ],
    "fields": {
      "name": "string",
      "problem": {
        "nullable": {
          "document": "Problem"
        }
      },
      "process": {
        "nullable": {
          "document": "HostProcess"
        }
      }
    }
  },
  "Forks": {
    "required": [
      "vm",
      "children"
    ],
    "fields": {
      "children": {
        "array": {
          "document": "ForkedChild"
        }
      },
      "vm": {
        "document": "Vm"
      }
    }
  },
  "GuestMemoryUse": {
    "required": [],
    "fields": {
      "available": "string",
      "file_caches": "string",
      "free": "string",
      "major_faults": {
        "nullable": "integer"
      },
      "minor_faults": {
        "nullable": "integer"
      },
      "out_of_memory_kills": {
        "nullable": "integer"
      },
      "swapped_in": "string",
      "swapped_out": "string",
      "total": "string"
    }
  },
  "HostDeviceSpec": {
    "required": [
      "address"
    ],
    "fields": {
      "address": "string",
      "id": {
        "nullable": "string"
      }
    }
  },
  "HostProcess": {
    "required": [
      "id"
    ],
    "fields": {
      "id": "integer"
    }
  },
  "IoSpec": {
    "required": [],
    "fields": {
      "workers": "integer"
    }
  },
  "LayerCounts": {
    "required": [
      "listed",
      "unlisted"
    ],
    "fields": {
      "listed": "integer",
      "unlisted": "integer"
    }
  },
  "LayerServerSpec": {
    "required": [
      "socket"
    ],
    "fields": {
      "on_timeout": "string",
      "socket": "string",
      "timeout_ms": {
        "nullable": "integer"
      }
    }
  },
  "LifecycleSpec": {
    "required": [],
    "fields": {
      "deadline": {
        "nullable": {
          "document": "DeadlineSpec"
        }
      },
      "forkable": "boolean",
      "hotplug": "boolean",
      "on_panic": "string",
      "on_reboot": "string",
      "on_stop": {
        "nullable": "string"
      },
      "panic_dump": {
        "nullable": "string"
      },
      "panic_snapshot": {
        "nullable": "string"
      },
      "shutdown_timeout_ms": "integer"
    }
  },
  "MemorySpec": {
    "required": [],
    "fields": {
      "huge_pages": "string",
      "max": "string",
      "prefault": "boolean",
      "shared": "boolean",
      "size": "string",
      "track_changes": "boolean"
    }
  },
  "NetworkSpec": {
    "required": [],
    "fields": {
      "backend": "string",
      "id": {
        "nullable": "string"
      },
      "mac": "string",
      "ports": {
        "array": "string"
      },
      "queues": "integer",
      "rate_limit_group": {
        "nullable": "string"
      },
      "reach": {
        "nullable": {
          "array": "string"
        }
      },
      "receive_rate_limit": {
        "nullable": {
          "document": "RateLimitSpec"
        }
      },
      "send_rate_limit": {
        "nullable": {
          "document": "RateLimitSpec"
        }
      },
      "socket": {
        "nullable": "string"
      },
      "tap": {
        "nullable": "string"
      },
      "vhost": "boolean"
    }
  },
  "PmemSpec": {
    "required": [
      "path"
    ],
    "fields": {
      "id": {
        "nullable": "string"
      },
      "path": "string",
      "rate_limit": {
        "nullable": {
          "document": "RateLimitSpec"
        }
      },
      "read_only": "boolean"
    }
  },
  "Problem": {
    "required": [
      "type",
      "title",
      "status",
      "code",
      "detail"
    ],
    "fields": {
      "code": "string",
      "detail": "string",
      "fix": {
        "nullable": "string"
      },
      "pointer": {
        "nullable": "string"
      },
      "status": "integer",
      "title": "string",
      "type": "string"
    }
  },
  "RateLimitSpec": {
    "required": [],
    "fields": {
      "bandwidth": "string",
      "bandwidth_burst": "string",
      "operations": {
        "nullable": "integer"
      },
      "operations_burst": {
        "nullable": "integer"
      }
    }
  },
  "ReclaimedMemory": {
    "required": [
      "size"
    ],
    "fields": {
      "size": "string"
    }
  },
  "SerialSpec": {
    "required": [],
    "fields": {
      "keep": "string",
      "output": "string",
      "path": {
        "nullable": "string"
      },
      "rate_limit": {
        "nullable": {
          "document": "RateLimitSpec"
        }
      }
    }
  },
  "ShareSpec": {
    "required": [
      "path"
    ],
    "fields": {
      "extended_attributes": "boolean",
      "path": "string",
      "read_only": "boolean",
      "tag": {
        "nullable": "string"
      }
    }
  },
  "Snapshot": {
    "required": [
      "id",
      "kiln",
      "architecture",
      "created",
      "memory_size"
    ],
    "fields": {
      "architecture": "string",
      "created": "string",
      "disks": {
        "array": "string"
      },
      "id": "string",
      "kiln": "string",
      "memory_size": "string",
      "parent": {
        "nullable": "string"
      }
    }
  },
  "SnapshotFormats": {
    "required": [
      "writes",
      "reads"
    ],
    "fields": {
      "reads": {
        "array": "integer"
      },
      "writes": "integer"
    }
  },
  "Stop": {
    "required": [
      "reason"
    ],
    "fields": {
      "exit_code": {
        "nullable": "integer"
      },
      "problem": {
        "nullable": {
          "document": "Problem"
        }
      },
      "reason": "string"
    }
  },
  "Version": {
    "required": [
      "version",
      "api",
      "features",
      "snapshot_format"
    ],
    "fields": {
      "api": "string",
      "features": {
        "array": "string"
      },
      "launch_id": {
        "nullable": "string"
      },
      "memory_protocol": {
        "array": "integer"
      },
      "snapshot_format": {
        "document": "SnapshotFormats"
      },
      "version": "string"
    }
  },
  "VhostUserSpec": {
    "required": [
      "type",
      "socket"
    ],
    "fields": {
      "id": {
        "nullable": "string"
      },
      "mac": "string",
      "queue_size": "integer",
      "queues": {
        "nullable": "integer"
      },
      "socket": "string",
      "type": "string"
    }
  },
  "Vm": {
    "required": [
      "name",
      "state",
      "process",
      "spec"
    ],
    "fields": {
      "addresses": {
        "map": "string"
      },
      "cpu": {
        "nullable": {
          "document": "VmCpu"
        }
      },
      "deadline": {
        "nullable": {
          "document": "VmDeadline"
        }
      },
      "disks": {
        "map": {
          "document": "VmDisk"
        }
      },
      "lost_writes": {
        "map": {
          "document": "Problem"
        }
      },
      "memory": {
        "nullable": {
          "document": "VmMemory"
        }
      },
      "name": "string",
      "panicked": "boolean",
      "process": {
        "document": "HostProcess"
      },
      "spec": {
        "document": "VmSpec"
      },
      "state": "string",
      "stop": {
        "nullable": {
          "document": "Stop"
        }
      }
    }
  },
  "VmCpu": {
    "required": [
      "count"
    ],
    "fields": {
      "count": "integer"
    }
  },
  "VmDeadline": {
    "required": [
      "time_left_ms"
    ],
    "fields": {
      "time_left_ms": "integer"
    }
  },
  "VmDisk": {
    "required": [
      "size"
    ],
    "fields": {
      "size": "string"
    }
  },
  "VmList": {
    "required": [
      "vms"
    ],
    "fields": {
      "vms": {
        "array": {
          "document": "Vm"
        }
      }
    }
  },
  "VmMemory": {
    "required": [
      "state"
    ],
    "fields": {
      "missing": "string",
      "size": "string",
      "state": "string"
    }
  },
  "VmSpec": {
    "required": [],
    "fields": {
      "balloon": {
        "nullable": {
          "document": "BalloonSpec"
        }
      },
      "boot": {
        "document": "BootSpec"
      },
      "cpu": {
        "document": "CpuSpec"
      },
      "disks": {
        "array": {
          "document": "DiskSpec"
        }
      },
      "host_devices": {
        "array": {
          "document": "HostDeviceSpec"
        }
      },
      "io": {
        "document": "IoSpec"
      },
      "lifecycle": {
        "document": "LifecycleSpec"
      },
      "memory": {
        "document": "MemorySpec"
      },
      "metadata": {
        "nullable": {
          "map": "any"
        }
      },
      "name": {
        "nullable": "string"
      },
      "networks": {
        "array": {
          "document": "NetworkSpec"
        }
      },
      "pmem": {
        "array": {
          "document": "PmemSpec"
        }
      },
      "rate_limits": {
        "map": {
          "document": "RateLimitSpec"
        }
      },
      "serial": {
        "document": "SerialSpec"
      },
      "shares": {
        "array": {
          "document": "ShareSpec"
        }
      },
      "vhost_user": {
        "array": {
          "document": "VhostUserSpec"
        }
      },
      "vsock": {
        "nullable": {
          "document": "VsockSpec"
        }
      }
    }
  },
  "VsockSpec": {
    "required": [],
    "fields": {
      "cid": "integer",
      "host_ports": {
        "map": "string"
      },
      "socket": "string"
    }
  },
  "WorkingSet": {
    "required": [
      "snapshot",
      "read_size",
      "written_size"
    ],
    "fields": {
      "read_size": "string",
      "snapshot": "string",
      "written_size": "string"
    }
  }
};
