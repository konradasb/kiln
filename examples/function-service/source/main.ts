/** The command line of the service. */

import { resolve } from "node:path";
import { parseArgs } from "node:util";

import { runService } from "./service.ts";

const USAGE = `usage: node source/main.ts --kernel FILE --image FILE [OPTION]...

  --kernel FILE            the guest kernel
  --image FILE             the root file system, with kiln-agent
  --functions DIRECTORY    a directory with a directory for each function (functions)
  --address ADDRESS        the address to listen on (127.0.0.1)
  --port PORT              the TCP port to listen on (8000)
  --memory SIZE            the memory of each VM (256MiB)
  --max-instances COUNT    the maximum number of VMs (8)
  --idle-seconds SECONDS   the time until an idle VM is ended (60)
  --request-seconds SECONDS  the time limit for a request (30)
  --kiln FILE              the program kiln (kiln)`;

const { values } = parseArgs({
  options: {
    kernel: { type: "string", default: "" },
    image: { type: "string", default: "" },
    functions: { type: "string", default: "functions" },
    address: { type: "string", default: "127.0.0.1" },
    port: { type: "string", default: "8000" },
    memory: { type: "string", default: "256MiB" },
    "max-instances": { type: "string", default: "8" },
    "idle-seconds": { type: "string", default: "60" },
    "request-seconds": { type: "string", default: "30" },
    kiln: { type: "string", default: "kiln" },
  },
});

/** Converts the value of an option to a number, which must be positive. */
function positive(name: "port" | "max-instances" | "idle-seconds" | "request-seconds"): number {
  const number = Number(values[name]);
  if (!(number > 0)) {
    throw new Error(`--${name} needs a positive number, and not ${values[name]}`);
  }
  return number;
}

if (values.kernel === "" || values.image === "") {
  console.error(USAGE);
  process.exit(2);
}

const interruption = new AbortController();
for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.on(signal, () => interruption.abort());
}
console.log("deploying the functions");
try {
  await runService(
    {
      machine: {
        command: [values.kiln],
        kernel: resolve(values.kernel),
        image: resolve(values.image),
        memory: values.memory,
      },
      limits: {
        maxInstances: positive("max-instances"),
        idleMs: positive("idle-seconds") * 1000,
      },
      functions: values.functions,
      address: values.address,
      port: positive("port"),
      requestLimitMs: positive("request-seconds") * 1000,
    },
    interruption.signal,
    ({ address, port }) => console.log(`listening on http://${address}:${port}`),
  );
} catch (error) {
  if (!interruption.signal.aborted) {
    throw error;
  }
}
