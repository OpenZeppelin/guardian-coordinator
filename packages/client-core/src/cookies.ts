interface StoredCookie {
  value: string;
  expiresAt: number | undefined;
  secure: boolean;
}

function expiry(attributes: string[], now: number): number | undefined {
  let expires: number | undefined;
  for (const attribute of attributes) {
    const maxAge = /^max-age=(-?\d+)$/i.exec(attribute);
    if (maxAge) return now + Number(maxAge[1]) * 1000;
    const date = /^expires=(.+)$/i.exec(attribute);
    if (date) {
      const at = Date.parse(date[1]);
      if (!Number.isNaN(at)) expires = at;
    }
  }
  return expires;
}

export class CookieJar {
  private readonly cookies = new Map<string, StoredCookie>();

  get size(): number {
    this.dropExpired();
    return this.cookies.size;
  }

  /** The Cookie header; `Secure` cookies only when `secureTransport` (https). */
  header(secureTransport = true): string | undefined {
    this.dropExpired();
    const sent = [...this.cookies].filter(([, { secure }]) => secureTransport || !secure);
    if (sent.length === 0) return undefined;
    return sent.map(([name, { value }]) => `${name}=${value}`).join('; ');
  }

  store(headers: Headers): void {
    const lines =
      typeof headers.getSetCookie === 'function'
        ? headers.getSetCookie()
        : (headers.get('set-cookie') ?? '').split(/,(?=[^;]+=)/).filter(Boolean);
    const now = Date.now();
    for (const line of lines) {
      const [pair, ...attributes] = line.split(';').map((part) => part.trim());
      const separator = pair.indexOf('=');
      if (separator <= 0) continue;
      const name = pair.slice(0, separator);
      const value = pair.slice(separator + 1);
      const expiresAt = expiry(attributes, now);
      const secure = attributes.some((attribute) => attribute.toLowerCase() === 'secure');
      const cleared = value === '' || (expiresAt !== undefined && expiresAt <= now);
      if (cleared) this.cookies.delete(name);
      else this.cookies.set(name, { value, expiresAt, secure });
    }
  }

  private dropExpired(): void {
    const now = Date.now();
    for (const [name, { expiresAt }] of this.cookies) {
      if (expiresAt !== undefined && expiresAt <= now) this.cookies.delete(name);
    }
  }
}
