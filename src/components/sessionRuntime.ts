type Stop = () => void;
type Handler<T> = (payload: T) => void;

export function createChatEvents<T extends object>(
  connect: (dispatch: Handler<T>) => Promise<Stop | null>,
) {
  const routes = new Map<string, Set<Handler<T>>>();
  let connection: Promise<Stop | null> | undefined;
  function dispatch(payload: T) {
    const event = Object.values(payload)[0];
    const owner = (payload as {session_id?: string}).session_id || event?.session_id || event?.plan?.session_id;
    routes.get(owner)?.forEach(handler => handler(payload));
  }
  return {
    async subscribe(id: string, handler: Handler<T>): Promise<Stop> {
      const listeners = routes.get(id) ?? new Set<Handler<T>>();
      routes.set(id, listeners);
      listeners.add(handler);
      const stop = await (connection ??= connect(dispatch));
      return () => {
        if (!listeners.delete(handler)) return;
        if (!listeners.size) routes.delete(id);
        if (!routes.size) {
          connection = undefined;
          stop?.();
        }
      };
    },
  };
}

export const historyPage = 80;
export function historyOffset(length: number, start = length, editing: number | null = null) {
  return Math.max(0, Math.min(start, length - historyPage, editing ?? length));
}

export function rememberSession(recent: string[], id: string) {
  return [id, ...recent.filter(value => value !== id)].slice(0, 3);
}
