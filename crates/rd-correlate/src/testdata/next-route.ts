// Route handler: runs on the Next.js server.
type CouponRequest = { code?: string };

export async function POST(request: Request) {
  const body = (await request.json()) as CouponRequest;
  const code = (body.code ?? '').trim().toUpperCase();
  switch (code) {
    case 'SAVE10':
      return Response.json({ status: 'ok', percent: 10 });
    case 'OLD5':
      return Response.json({ status: 'expired' });
    default:
      return Response.json({ status: 'unknown' });
  }
}
