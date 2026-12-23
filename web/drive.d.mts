export interface HttpAnswer {
  status: number;
  body: Uint8Array;
}
export interface Host {
  http?(
    head: { method: string; url: string; headers: Record<string, string> },
    body: Uint8Array,
    limit: number,
  ): HttpAnswer;
  sleep?(ms: number): void;
}
export interface Module {
  call(request: Record<string, unknown>): any;
  callWith(request: Record<string, unknown>, input?: Uint8Array): { ok: any; data: Uint8Array };
}
export class DriveError extends Error {
  kind: string;
}
export function load(wasm: BufferSource, host?: Host): Promise<Module>;
export function toBase64(bytes: Uint8Array): string;
export function fromBase64(text: string): Uint8Array;
