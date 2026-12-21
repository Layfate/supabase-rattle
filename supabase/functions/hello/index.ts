// The Edge Function that the integration tests call.
Deno.serve(async (request: Request) => {
  if (request.headers.get("accept") === "application/octet-stream") {
    return new Response(new Uint8Array([0, 1, 2, 254, 255]), {
      headers: { "Content-Type": "application/octet-stream" },
    });
  }
  let name = "there";
  if (request.method === "POST") {
    try {
      const body = await request.json();
      if (typeof body.name === "string") name = body.name;
    } catch {
      // No body, or not JSON.
    }
  }
  return new Response(
    JSON.stringify({
      greeting: `Hi ${name}`,
      method: request.method,
      region: request.headers.get("x-region"),
      custom: request.headers.get("x-custom"),
    }),
    { headers: { "Content-Type": "application/json" } },
  );
});
