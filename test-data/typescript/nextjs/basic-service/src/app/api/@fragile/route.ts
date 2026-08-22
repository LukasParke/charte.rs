/** Parallel slots are page-scoped; a route here is not addressable. */
export async function GET() {
  return new Response(null, { status: 501 });
}
