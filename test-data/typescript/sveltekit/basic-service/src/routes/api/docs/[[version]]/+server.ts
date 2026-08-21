import { json } from '@sveltejs/kit';

export async function GET({ params }) {
  return json({ version: params.version ?? 'v1' });
}

export async function HEAD({ url }) {
  const format = url.searchParams.get('format');
  if (format === 'none') {
    return new Response(null, { status: 404 });
  }
  return new Response(null, { status: 204 });
}
