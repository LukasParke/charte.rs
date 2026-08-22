/** Legacy catch-all kept for old clients. */
export async function GET() {
  return new Response(null, { status: 410 });
}
