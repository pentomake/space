const RETRY_BASE_MS = 400;
const RETRY_MAX_MS = 5000;
const CALL_TIMEOUT_MS = 20000;
const SESSION_TIMEOUT_MS = 5000;

export class RpcClient {

  constructor(url, handlers = {}) {
    this.url = url;
    this.handlers = handlers;
    this.ws = null;
    this.nextId = 1;
    this.pending = new Map();
    this.userClosed = false;
    this.opened = false;
    this.attempt = 0;
    this.retryTimer = null;
    this.checking = false;
  }

  get connected() {
    return this.ws !== null && this.ws.readyState === WebSocket.OPEN;
  }

  connect() {
    this.userClosed = false;
    this.open();
  }

  close() {
    this.userClosed = true;
    this.clearRetry();
    const ws = this.ws;
    this.ws = null;
    this.opened = false;
    if (ws) {
      try {
        ws.close();
      } catch {

      }
    }
    this.failPending("Connection closed");
  }

  clearRetry() {
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
  }

  open() {
    if (this.userClosed) return;
    this.clearRetry();
    let ws;
    try {
      ws = new WebSocket(this.url);
    } catch {
      this.scheduleRetry();
      return;
    }
    this.ws = ws;

    ws.onopen = () => {
      if (this.ws !== ws) return;
      this.opened = true;
      this.attempt = 0;
      this.handlers.onOpen?.();
    };

    ws.onmessage = (event) => {
      if (this.ws !== ws) return;
      if (typeof event.data !== "string") return;
      let frame;
      try {
        frame = JSON.parse(event.data);
      } catch {
        return;
      }
      if (!frame || typeof frame.id !== "number") return;
      this.route(frame);
    };

    ws.onerror = () => {

    };

    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.ws = null;
      const wasOpen = this.opened;
      this.opened = false;
      this.failPending("Connection lost");
      this.handlers.onClose?.(wasOpen);
      if (this.userClosed) return;

      this.verifySession();
      this.scheduleRetry();
    };
  }

  scheduleRetry() {
    if (this.userClosed || this.retryTimer !== null) return;
    const delay =
      Math.min(RETRY_MAX_MS, RETRY_BASE_MS * Math.pow(2, this.attempt)) +
      Math.floor(Math.random() * 250);
    this.attempt = Math.min(this.attempt + 1, 8);
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      this.open();
    }, delay);
  }

  async verifySession() {
    if (this.checking) return;
    this.checking = true;
    try {
      const controller = new AbortController();
      const timer = setTimeout(() => controller.abort(), SESSION_TIMEOUT_MS);
      let res;
      try {
        res = await fetch("/api/session", {
          credentials: "same-origin",
          cache: "no-store",
          signal: controller.signal,
        });
      } finally {
        clearTimeout(timer);
      }
      if (!res.ok) return;
      const body = await res.json();
      if (body && body.paired === false && !this.userClosed) {
        this.stopForUnpair();
      }
    } catch {

    } finally {
      this.checking = false;
    }
  }

  stopForUnpair() {
    this.userClosed = true;
    this.clearRetry();
    const ws = this.ws;
    this.ws = null;
    if (ws) {
      try {
        ws.close();
      } catch {

      }
    }
    this.failPending("Pairing removed");
    this.handlers.onUnpaired?.();
  }

  route(frame) {
    const entry = this.pending.get(frame.id);
    if (!entry) return;
    if (typeof frame.err === "string") {
      this.pending.delete(frame.id);
      entry.settleError(new Error(frame.err));
      return;
    }
    if (Object.prototype.hasOwnProperty.call(frame, "ok")) {
      if (entry.kind === "call") {
        this.pending.delete(frame.id);
        entry.settleOk(frame.ok);
      }
      return;
    }
    if (Object.prototype.hasOwnProperty.call(frame, "item")) {
      if (entry.kind === "stream") {
        try {
          entry.handlers.onItem?.(frame.item);
        } catch (err) {
          console.error("stream item handler failed", err);
        }
      }
      return;
    }
    if (frame.done) {
      if (entry.kind === "stream") {
        this.pending.delete(frame.id);
        entry.handlers.onDone?.();
      }
    }
  }

  failPending(reason) {
    const entries = [...this.pending.values()];
    this.pending.clear();
    for (const entry of entries) {
      entry.settleError(new Error(reason));
    }
  }

  call(method, params = {}, { timeout = CALL_TIMEOUT_MS } = {}) {
    return new Promise((resolve, reject) => {
      if (!this.connected) {
        reject(new Error("Not connected to your computer"));
        return;
      }
      const id = this.nextId++;
      const timer = setTimeout(() => {
        if (this.pending.delete(id)) {
          reject(new Error(`${method} timed out`));
        }
      }, timeout);
      this.pending.set(id, {
        kind: "call",
        settleOk(value) {
          clearTimeout(timer);
          resolve(value ?? null);
        },
        settleError(error) {
          clearTimeout(timer);
          reject(error);
        },
      });
      try {
        this.ws.send(JSON.stringify({ id, method, params }));
      } catch {
        this.pending.delete(id);
        clearTimeout(timer);
        reject(new Error("Connection lost"));
      }
    });
  }

  stream(method, params = {}, handlers = {}) {
    let id = null;
    let finished = false;
    if (this.connected) {
      id = this.nextId++;
      this.pending.set(id, {
        kind: "stream",
        handlers: {
          onItem(value) {
            if (finished) return;
            handlers.onItem?.(value);
          },
          onDone() {
            finished = true;
            handlers.onDone?.();
          },
        },
        settleError(error) {
          if (finished) return;
          finished = true;
          handlers.onError?.(error.message || String(error));
        },
      });
      try {
        this.ws.send(JSON.stringify({ id, method, params }));
      } catch (err) {
        this.pending.delete(id);
        finished = true;
        handlers.onError?.(err.message || String(err));
      }
    }
    return {
      cancel: () => {
        if (finished) return;
        finished = true;
        if (id !== null && this.pending.delete(id) && this.connected) {
          try {
            this.ws.send(JSON.stringify({ id, cancel: true }));
          } catch {

          }
        }
      },
    };
  }
}
