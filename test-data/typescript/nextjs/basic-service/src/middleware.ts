import { NextRequest, NextResponse } from 'next/server';

/** Session gate applied to every request before routing. */
export function authMiddleware(request: NextRequest) {
  const session = request.cookies.get('session');
  if (!session) {
    return NextResponse.json({ error: 'unauthorized' }, { status: 401 });
  }
  return NextResponse.next();
}
