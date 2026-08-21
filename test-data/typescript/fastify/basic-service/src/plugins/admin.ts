// Admin routes registered from server.ts as a cross-file plugin via
// fastify.register(adminRoutes, ...). Route collection runs over every parsed
// TypeScript file, so the scoped `admin` instance here participates in prefix
// composition even though this file never imports fastify itself.

export async function adminRoutes(admin) {
  admin.get('/ping', async () => ({ status: 'ok' }));
}
