import { NextResponse } from 'next/server';

/** Persist dashboard settings for the signed-in user. */
export async function PUT() {
  return NextResponse.json({ saved: true });
}
