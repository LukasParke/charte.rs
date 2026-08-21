import { json } from '@sveltejs/kit';
import type { RequestHandler } from './$types';

export const GET: RequestHandler = async ({ params, url }) => {
  const tag = url.searchParams.get('tag');
  return json({ page: Number(params.page), tag });
};
