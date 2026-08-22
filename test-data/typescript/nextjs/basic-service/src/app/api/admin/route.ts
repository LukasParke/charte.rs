import { NextRequest, NextResponse } from 'next/server';
import { HTTPStatus } from './http-status';

interface AdminContext {
  request: NextRequest;
  requireAdmin: boolean;
  handler: () => Promise<NextResponse>;
}

function withAdmin(context: AdminContext) {
  return context.handler();
}

/** Rotate the admin API key set. */
export async function POST(request: NextRequest) {
  return withAdmin({
    request,
    requireAdmin: true,
    handler: async () => {
      if (!request.cookies.get('admin')) {
        return toErrorResponse({ status: HTTPStatus.S403_Forbidden, message: 'nope' });
      }
      return NextResponse.json({ rotated: true });
    },
  });
}

function toErrorResponse(_: { status: number; message: string }) {
  return NextResponse.json({}, { status: 403 });
}
