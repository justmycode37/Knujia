export type ErrorInfo = {
  /** What the agent can do about it, most useful first. */
  next?: string[];
  data?: Record<string, unknown>;
  status?: number;
};

/** An error an agent can act on: a stable code, a plain message and next steps. */
export class KnujiaError extends Error {
  code: string;
  next: string[];
  data: Record<string, unknown>;
  status: number;

  constructor(code: string, message: string, info: ErrorInfo = {}) {
    super(message);
    this.code = code;
    this.next = info.next ?? [];
    this.data = info.data ?? {};
    this.status = info.status ?? 400;
  }

  toJSON() {
    return {
      code: this.code,
      message: this.message,
      ...(this.next.length ? { next: this.next } : {}),
      ...this.data,
    };
  }
}

export function fail(code: string, message: string, info?: ErrorInfo): never {
  throw new KnujiaError(code, message, info);
}
