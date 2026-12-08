/** Diagnostic output only. Never use this to alter requests or stored source data. */
export function redactError(value: unknown): string {
  return String(value)
    .replace(/(?:[a-z][a-z0-9+.-]*:\/\/|https?%3a%2f%2f)[^\s"'<>]+/gi, '[URL REDACTED]')
    .replace(/(\b(?:username|user|password|passwd|token|access_token|api_key|authorization|cookie)\b["']?\s*[:=]\s*)[^\r\n,;}]+/gi, '$1[REDACTED]');
}
