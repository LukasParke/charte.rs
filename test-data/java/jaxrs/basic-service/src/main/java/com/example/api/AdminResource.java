package com.example.api;

import jakarta.annotation.security.DenyAll;
import jakarta.annotation.security.PermitAll;
import jakarta.annotation.security.RolesAllowed;
import jakarta.ws.rs.DELETE;
import jakarta.ws.rs.GET;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import org.eclipse.microprofile.openapi.annotations.tags.Tag;

// Locks class-level @Tag + @RolesAllowed inheritance and method-level
// overrides, plus the non-literal @Tag negative diagnostic.
@Path("/admin")
@Tag(name = "admin")
@Tag(name = "ops")
@RolesAllowed({"ADMIN", "SUPPORT"})
public class AdminResource {

    /** Purges the admin cache; inherits the class-level roles. */
    @Path("/cache")
    @DELETE
    public String purgeCache() {
        return "{}";
    }

    @Path("/users/{id}")
    @GET
    @Tag(name = "directory")
    @RolesAllowed({"ADMIN", "USER"})
    public String userSnapshot(@PathParam("id") String id) {
        return id;
    }

    @Path("/ping")
    @GET
    @PermitAll
    public String ping() {
        return "pong";
    }

    @Path("/vault")
    @GET
    @DenyAll
    public String vault() {
        return "{}";
    }

    // Non-literal @Tag name: locked negative case for
    // CHARTE_RS_JAXRS_TAG_NAME_MISSING; the route is still emitted, only the
    // tag is skipped.
    private static final String DYNAMIC_TAG = "dynamic";

    @Path("/dynamic")
    @GET
    @Tag(name = DYNAMIC_TAG)
    public String dynamicTag() {
        return "{}";
    }
}
