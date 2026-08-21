import { json } from '@sveltejs/kit';
import type { RequestHandler } from './$types';

// `RemoteResult` is intentionally not declared in this module: both payload
// type references fall back to shape inference and emit
// CHARTE_RS_SVELTEKIT_UNKNOWN_TYPE_REF diagnostics.
export const GET: RequestHandler<RouteVars, RemoteResult> = async () => {
  return json({ ok: true } as RemoteResult);
};
