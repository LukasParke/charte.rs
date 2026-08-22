import { NextRequest } from 'next/server';

/** Proxy binary blobs from object storage. */
export async function POST(request: NextRequest, context: { params: Promise<{ path: string[] }> }) {
  const { path } = await context.params;
  return new Response(null, { status: 204, headers: { 'x-path': path.join('/') } });
}
