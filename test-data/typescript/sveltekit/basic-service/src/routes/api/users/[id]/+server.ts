import { error, json, redirect, text } from '@sveltejs/kit';
import type { RequestHandler } from './$types';

export const GET: RequestHandler = async ({ params, url, request, cookies, setHeaders }) => {
  const include = url.searchParams.get('include');
  const traceID = request.headers.get('x-trace-id');
  const session = cookies.get('session');

  setHeaders({ 'X-Trace-ID': traceID ?? 'missing' });

  if (!session) {
    redirect(302, '/login');
  }

  if (params.id === 'missing') {
    error(404, 'user not found');
  }

  return json({ id: params.id, include });
};

export async function PUT({ params, request }) {
  const body = await request.json();
  return json({ id: params.id, ...body }, { status: 202 });
}

export async function DELETE({ params }) {
  return text(`deleted ${params.id}`, { status: 204 });
}
