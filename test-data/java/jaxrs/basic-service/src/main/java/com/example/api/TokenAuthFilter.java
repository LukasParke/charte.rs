package com.example.api;

import jakarta.ws.rs.container.ContainerRequestContext;
import jakarta.ws.rs.container.ContainerRequestFilter;
import jakarta.ws.rs.ext.Provider;
import java.io.IOException;

// Auth-hinted @Provider filter: its class name promotes one MiddlewareFact
// plus an HTTP bearer SecurityFact onto every route in the scanned set.
// JAX-RS wires filters through deployment, so the application-wide scope is
// a documented approximation.
@Provider
public class TokenAuthFilter implements ContainerRequestFilter {
    @Override
    public void filter(ContainerRequestContext context) throws IOException {
        String authorization = context.getHeaderString("Authorization");
        if (authorization == null || authorization.isBlank()) {
            context.abortWith(jakarta.ws.rs.core.Response
                .status(jakarta.ws.rs.core.Response.Status.UNAUTHORIZED).build());
        }
    }
}
