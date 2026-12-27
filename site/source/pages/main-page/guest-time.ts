//! The times for which a guest does not run: during a snapshot, and between the two
//! processes of a live migration.

import { MIGRATION_PAUSE, SNAPSHOT_PAUSE } from "../../benchmarks/metric-names.ts";
import { type HostResults, RUNS } from "../../benchmarks/results.ts";
import { duration } from "../../benchmarks/rounding.ts";
import { drawCopy } from "../../figures/copy-passes.ts";
import { drawDurations } from "../../figures/durations.ts";
import { html, type Markup } from "../../html.ts";
import { GUEST } from "./guest.ts";

/** Renders the section. */
export function renderGuestTime(results: HostResults): Markup {
  const time = (metric: string) => duration(results.median(metric));
  return html`<section class="guest-time" aria-labelledby="snapshots">
<div class="heading">
<h2 id="snapshots">A snapshot stops the guest for ${time(SNAPSHOT_PAUSE)}</h2>
<p class="lead">Kiln copies the memory while the guest runs, and pauses it only for the pages that were written last.</p>
</div>
<div role="img" aria-label="Three passes of a copy. The first one copies all pages while the guest runs. The second one copies only the pages that the guest wrote during the first one. The guest is paused only for the last pass, which copies the few pages written during the second one.">${drawCopy(time(SNAPSHOT_PAUSE))}</div>
<p class="conditions">The pause is measured. The number of pages is an example, and not to scale.</p>
<div class="pair">
<div>
<h3>Pause for a snapshot</h3>
<p>The snapshot is of the moment of the pause. The disks are copied after it, while the guest runs again. <a href="docs/snapshots/">Snapshots</a></p>
${drawDurations(results, SNAPSHOT_PAUSE)}
</div>
<div>
<h3>Pause for a live migration</h3>
<p>The guest continues in another process, on this host or on another one. Most of its memory is copied before the pause. <a href="docs/migration/">Live migration</a></p>
${drawDurations(results, MIGRATION_PAUSE)}
</div>
</div>
<p class="conditions">Medians of ${RUNS} runs on an AWS ${results.host.instance} server, with a guest of ${GUEST.mebibytes} MiB. The length of a bar is the time, and each group has a scale of its own. ${results.versions}.</p>
</section>`;
}
