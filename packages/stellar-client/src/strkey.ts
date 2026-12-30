const ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';

export type StrkeyType = 'account' | 'contract' | 'muxed' | 'claimable' | 'pool' | 'muxed-contract';

const FORMS: Record<StrkeyType, { version: number; length: number }> = {
  account: { version: 6 << 3, length: 32 },
  contract: { version: 2 << 3, length: 32 },
  muxed: { version: 12 << 3, length: 40 },
  claimable: { version: 1 << 3, length: 33 },
  pool: { version: 11 << 3, length: 32 },
  'muxed-contract': { version: 22 << 3, length: 40 },
};

function crc16(bytes: Uint8Array): number {
  let crc = 0;
  for (const byte of bytes) {
    crc ^= byte << 8;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = crc & 0x8000 ? ((crc << 1) ^ 0x1021) & 0xffff : (crc << 1) & 0xffff;
    }
  }
  return crc;
}

function base32(bytes: Uint8Array): string {
  let out = '';
  let bits = 0;
  let value = 0;
  for (const byte of bytes) {
    value = (value << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      out += ALPHABET[(value >> bits) & 31];
    }
    value &= (1 << bits) - 1;
  }
  if (bits > 0) out += ALPHABET[(value << (5 - bits)) & 31];
  return out;
}

function fromBase32(text: string): Uint8Array | null {
  const out = new Uint8Array(Math.floor((text.length * 5) / 8));
  let bits = 0;
  let value = 0;
  let index = 0;
  for (const c of text) {
    const digit = ALPHABET.indexOf(c);
    if (digit < 0) return null;
    value = ((value << 5) | digit) & 0xffff;
    bits += 5;
    if (bits >= 8) {
      bits -= 8;
      out[index] = (value >> bits) & 0xff;
      index += 1;
    }
  }
  return out;
}

export function encodeStrkey(type: StrkeyType, payload: Uint8Array): string {
  const { version, length } = FORMS[type];
  if (payload.length !== length) throw new RangeError(`${type} strkey payload must be ${length} bytes`);
  const body = new Uint8Array(1 + length + 2);
  body[0] = version;
  body.set(payload, 1);
  const crc = crc16(body.subarray(0, 1 + length));
  body[1 + length] = crc & 0xff;
  body[2 + length] = crc >> 8;
  return base32(body);
}

export function decodeStrkey(text: string): { type: StrkeyType; payload: Uint8Array } | null {
  const bytes = fromBase32(text);
  if (bytes === null || bytes.length < 3) return null;
  const entry = (Object.entries(FORMS) as [StrkeyType, { version: number; length: number }][]).find(
    ([, form]) => form.version === bytes[0] && form.length === bytes.length - 3,
  );
  if (entry === undefined) return null;
  const [type] = entry;
  const payload = bytes.slice(1, bytes.length - 2);
  if (type === 'claimable' && payload[0] !== 0) return null;
  const crc = crc16(bytes.subarray(0, bytes.length - 2));
  if (bytes[bytes.length - 2] !== (crc & 0xff) || bytes[bytes.length - 1] !== crc >> 8) return null;
  return encodeStrkey(type, payload) === text ? { type, payload } : null;
}

export function strkeyPayload(text: string, type: StrkeyType): Uint8Array | null {
  const decoded = decodeStrkey(text);
  return decoded !== null && decoded.type === type ? decoded.payload : null;
}
