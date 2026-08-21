import { fail } from '@sveltejs/kit';
import type { Actions } from './$types';

/** Account maintenance endpoints backed by progressive-enhancement forms. */
export const actions = {
  rename: async ({ request }) => {
    const form = await request.formData();
    const name = form.get('name');
    if (!name) {
      return fail(400, { name });
    }
    return { name };
  },
  async close() {
    return { closed: true };
  },
  logout: () => {
    return { ok: true };
  }
} satisfies Actions;

export const load = async () => {
  return { ready: true };
};
