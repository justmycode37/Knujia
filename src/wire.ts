import { fail } from './errors.ts';

/*
 * File contents travel as one binary message: the length of a JSON header in four bytes, the
 * header with [hash, size] pairs, then all contents back to back.
 */

export function pack(blobs: [hash: string, data: Buffer][]): Buffer {
  const header = Buffer.from(JSON.stringify(blobs.map(([hash, data]) => [hash, data.length])));
  const length = Buffer.alloc(4);
  length.writeUInt32BE(header.length);
  return Buffer.concat([length, header, ...blobs.map(([, data]) => data)]);
}

export function unpack(message: Buffer): Map<string, Buffer> {
  const broken = (): never => fail('bad_input', 'The file contents arrived damaged.');
  if (message.length < 4) broken();
  let at = 4 + message.readUInt32BE(0);
  if (at > message.length) broken();
  const out = new Map<string, Buffer>();
  for (const [hash, size] of JSON.parse(message.subarray(4, at).toString('utf8')) as [string, number][]) {
    if (!Number.isSafeInteger(size) || size < 0 || at + size > message.length) broken();
    out.set(hash, message.subarray(at, at + size));
    at += size;
  }
  return out;
}
