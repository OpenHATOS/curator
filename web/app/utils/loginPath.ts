/**
 * True for the login page. The static server redirects /login to /login/, so a
 * trailing slash counts as the same page. "/loginx" is a different page.
 */
export function isLoginPath(path: string): boolean {
  return path.replace(/\/+$/, '') === '/login'
}
