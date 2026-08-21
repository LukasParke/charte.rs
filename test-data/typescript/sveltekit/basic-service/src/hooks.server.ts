import type { Handle } from '@sveltejs/kit';

/**
 * Global auth gate. hooks.server.ts is runtime-global middleware, not a
 * per-route construct: this adapter deliberately extracts nothing from it,
 * including its auth-ish session checks.
 */
export const handle: Handle = async ({ event, resolve }) => {
  const token =
    event.cookies.get('session') ?? event.request.headers.get('authorization');
  if (!token) {
    return new Response('unauthorized', { status: 401 });
  }
  return resolve(event);
};
