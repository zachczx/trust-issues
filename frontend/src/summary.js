import { formatNumber } from './format.js';

// What a run that ended comes to, for the headline and the summary, so the two
// cannot disagree. run is a run record.
export function verdict(run) {
  const { error_count: errors, unverified_count: unverified, warn_count: warnings } = run;
  if (errors) {
    return {
      tone: 'error',
      count: errors,
      text: `${formatNumber(errors)} ${errors === 1 ? 'file needs' : 'files need'} attention`,
    };
  }
  if (run.status !== 'completed') {
    return {
      tone: unverified || warnings ? 'warn' : 'running',
      count: unverified || warnings,
      text: `Paused at ${formatNumber(run.checked_files)} of ${formatNumber(run.total_files)}`,
    };
  }
  if (unverified) {
    return {
      tone: 'warn',
      count: unverified,
      text: `No errors found · ${formatNumber(unverified)} not fully checked`,
    };
  }
  if (warnings) {
    return {
      tone: 'warn',
      count: warnings,
      text: `No errors · ${formatNumber(warnings)} ${warnings === 1 ? 'warning' : 'warnings'}`,
    };
  }
  if (!run.checked_files) return { tone: 'idle', count: 0, text: 'No files found to check' };
  return {
    tone: 'settled',
    count: 0,
    // Tier 1 does not look inside a picture or a video.
    text: run.tier === 'tier1' ? 'No structural problems found' : 'All audited files healthy',
  };
}

// The findings the viewer can show. A folder, or a file with nothing in it, has no picture.
export function canPreview(finding) {
  return (
    (finding.media_kind === 'photo' || finding.media_kind === 'video') && finding.size_bytes > 0
  );
}

const drawn =
  /^\.(jpe?g|jpe|jfif|jif|mpo|insp|a?png|gif|webp|bmp|dib|avifs?)$/;

// Pictures the window draws by itself. The others need a tool to run for each.
export function isDrawn(finding) {
  return canPreview(finding) && drawn.test(finding.ext);
}

const order = ['error', 'unverified', 'warn'];

// The findings by kind of problem, the most serious first and then the most common.
export function groupByCode(findings) {
  const groups = new Map();
  for (const { status, code } of findings) {
    const key = `${status} ${code}`;
    const group = groups.get(key) ?? { key, status, code, count: 0 };
    group.count++;
    groups.set(key, group);
  }
  return [...groups.values()].sort(
    (a, b) => order.indexOf(a.status) - order.indexOf(b.status) || b.count - a.count
  );
}
