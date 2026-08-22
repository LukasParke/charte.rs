import { NextRequest, NextResponse } from 'next/server';

type RouteProps = { params: Promise<{ id: string }> };

/** Fetch a single user by identifier. */
export async function GET(_request: NextRequest, props: RouteProps) {
  const { id } = await props.params;
  return NextResponse.json({ id, user: { id } });
}
