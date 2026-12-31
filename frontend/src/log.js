// A line about a file reads "path — what was found (code)". Others are only a message.
export function readLine(entry) {
  const [, path, message, code] = /^(.+?) — (.+) \((\w+)\)$/s.exec(entry.message) ?? [];
  if (!path || entry.level === 'info' || /^Audit \w+ — /.test(entry.message)) {
    return { path: '', message: entry.message, code: '' };
  }
  return { path, message, code };
}

export const logFilters = [
  ['error', 'error', 'errors'],
  ['unverified', 'not fully checked', 'not fully checked'],
  ['warn', 'warning', 'warnings'],
];

// How many lines about files there are at each level.
export function countLines(entries) {
  const counts = { error: 0, unverified: 0, warn: 0 };
  for (const entry of entries) {
    if (entry.level in counts && readLine(entry).path) counts[entry.level]++;
  }
  return counts;
}
