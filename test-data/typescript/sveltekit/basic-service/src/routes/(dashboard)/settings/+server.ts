import { json, text } from '@sveltejs/kit';

export async function GET() {
  return json({ settings: true });
}

export function POST() {
  return text('updated', { status: 202 });
}

export function OPTIONS() {
  return new Response(null, {
    status: 204,
    headers: { Allow: 'GET, POST, OPTIONS' },
  });
}
