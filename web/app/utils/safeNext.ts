/**
 * Returns the `next` query value when it is a same-origin path, else "/".
 * Rejects "//host" and "/\host" (browsers read both as another origin) and
 * any tab or line break, which browsers strip before parsing.
 */
export function safeNext(value: unknown): string {
  if (typeof value !== 'string') return '/'
  if (!value.startsWith('/')) return '/'
  if (value.startsWith('//') || value.startsWith('/\\')) return '/'
  if (/[\t\r\n]/.test(value)) return '/'
  return value
}
