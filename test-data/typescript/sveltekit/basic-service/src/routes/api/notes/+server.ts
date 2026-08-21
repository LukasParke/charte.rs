import { error, json } from '@sveltejs/kit';
import type { RequestHandler } from './$types';

export const PATCH: RequestHandler = async (event) => {
  const note = await event.request.json();
  const author = event.request.headers.get('x-author');
  const verbose = event.url.searchParams.get('verbose');
  const theme = event.cookies.get('theme');

  if (!note) {
    error(400, 'note required');
  }

  return json({ note, author, verbose, theme }, { status: 200 });
};
