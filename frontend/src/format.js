export function formatBytes(bytes) {
  if (!bytes || bytes === 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let val = bytes;
  let i = 0;
  while (val >= 1024 && i < units.length - 1) {
    val /= 1024;
    i++;
  }
  return `${val >= 100 || i === 0 ? val.toFixed(0) : val.toFixed(val >= 10 ? 1 : 2)} ${units[i]}`;
}

export function formatNumber(n) {
  return (n ?? 0).toLocaleString();
}

export function formatDuration(secs) {
  if (secs == null || !isFinite(secs) || secs < 0) return '—';
  const s = Math.round(secs);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const remS = s % 60;
  if (m < 60) return `${m}m ${remS}s`;
  const h = Math.floor(m / 60);
  const remM = m % 60;
  return `${h}h ${remM}m`;
}

// The time left, no more exact than it can be known.
export function formatTimeLeft(secs) {
  if (secs < 60) return 'Under a minute left';
  const minutes = Math.round(secs / 60);
  if (minutes < 60) return `About ${minutes} min left`;
  const round = Math.round(minutes / 5) * 5;
  const rest = round % 60;
  return `About ${Math.floor(round / 60)} h${rest ? ` ${rest} min` : ''} left`;
}

export function formatTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

export function formatDateTime(iso) {
  if (!iso) return '—';
  const d = new Date(iso);
  if (isNaN(d.getTime())) return iso;
  return d.toLocaleString([], {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

export function tierLabel(tier) {
  switch (tier) {
    case 'tier1':
      return 'Tier 1 · Structure';
    case 'tier2':
      return 'Tier 2 · Photos + Probes';
    case 'tier3':
      return 'Tier 3 · Deep Video';
    default:
      return tier || 'Tier 1';
  }
}

export function statusLabel(status) {
  const map = { ok: 'Healthy', warn: 'Warning', error: 'Error', unverified: 'Not fully checked' };
  return map[status] || status;
}

export function codeLabel(code) {
  const map = {
    ok: 'Healthy',
    zero_byte: '0 bytes',
    all_zero: 'Null-filled',
    tiny_media: 'Tiny file',
    bad_header: 'Bad header',
    truncated_jpeg: 'Truncated JPEG',
    truncated_png: 'Truncated PNG',
    truncated_gif: 'Truncated GIF',
    truncated_heic: 'Truncated HEIC or AVIF',
    truncated_psd: 'Truncated PSD',
    truncated_video: 'Truncated video',
    missing_moov: 'Missing moov',
    missing_mdat: 'Missing mdat',
    bad_container: 'Broken container',
    decode_error: 'Decode failed',
    ffprobe_error: 'Probe failed',
    video_stream_error: 'Video decode error',
    zero_duration: '0s duration',
    missing_picture: 'Missing picture',
    rough_edge: 'Abrupt cut',
    sound_only: 'Sound only',
    end_not_checked: 'End not checked',
    io_error: 'I/O error',
    non_media: 'Non-media',
    tool_error: 'Tool error',
    tool_missing: 'Tool missing',
    unreadable: 'Cannot be read',
    unsupported_format: 'Unsupported format',
    check_crashed: 'Decoder crashed',
  };
  return map[code] || code;
}
