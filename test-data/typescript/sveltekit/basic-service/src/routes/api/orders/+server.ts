import { error, json } from '@sveltejs/kit';
import type { RequestHandler } from './$types';

interface OrderItem {
  sku: string;
  quantity: number;
  giftWrapped?: boolean;
}

interface OrderPayload {
  id: string;
  items: OrderItem[];
  total: number;
  tags: string[];
  note?: string;
  meta: Record<string, string>;
  customer: OrderCustomer;
}

interface OrderCustomer {
  email: string;
  name: string | null;
}

type OrderSummary = {
  id: string;
  itemCount: number;
};

export const GET: RequestHandler<RouteVars, OrderSummary> = async () => {
  return json({ id: 'ord_1', itemCount: 2 });
};

/**
 * Creates an order from a validated OrderPayload body.
 */
export const POST: RequestHandler<RouteVars, OrderPayload> = async ({
  request,
  locals,
}) => {
  const viewer = locals.user;
  const body = (await request.json()) as OrderPayload;

  if (!body.id) {
    error(400, 'id required');
  }

  return json(body satisfies OrderPayload, { status: 201 });
};
