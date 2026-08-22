import { NextRequest, NextResponse } from 'next/server';

/** List known users, optionally filtered by `search`. */
export async function GET(request: NextRequest) {
  const search = request.nextUrl.searchParams.get('search');
  const traceId = request.headers.get('x-trace-id');
  return NextResponse.json({ users: [], search, traceId });
}

export async function POST(request: NextRequest) {
  const body = await request.json();
  return NextResponse.json({ created: body }, { status: 201 });
}
