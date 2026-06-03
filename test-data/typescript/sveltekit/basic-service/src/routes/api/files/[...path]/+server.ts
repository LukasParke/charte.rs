import { json } from '@sveltejs/kit';

export async function POST(event) {
  const form = await event.request.formData();
  const name = form.get('name');

  return new Response(JSON.stringify({ path: event.params.path, name }), {
    status: 201,
    headers: {
      'Content-Type': 'application/json',
      'X-Fixture': 'sveltekit',
    },
  });
}

export function GET({ params }) {
  return json({ path: params.path });
}
