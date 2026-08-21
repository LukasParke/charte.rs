import { json, redirect } from '@sveltejs/kit';

/// Reports the current service mode and honors `?mode=redirect` probes.
export async function GET({ url }) {
  const mode = url.searchParams.get('mode');

  if (mode === 'redirect') {
    redirect(307, '/api/status');
  }

  const fallback = Number(url.searchParams.get('fallback') ?? 200);

  return json({ mode }, { status: fallback });
}
