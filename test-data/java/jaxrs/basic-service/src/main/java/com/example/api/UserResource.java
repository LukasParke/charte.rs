package com.example.api;

import jakarta.ws.rs.BeanParam;
import jakarta.ws.rs.Consumes;
import jakarta.ws.rs.CookieParam;
import jakarta.ws.rs.DELETE;
import jakarta.ws.rs.FormParam;
import jakarta.ws.rs.GET;
import jakarta.ws.rs.HeaderParam;
import jakarta.ws.rs.POST;
import jakarta.ws.rs.PUT;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import jakarta.ws.rs.Produces;
import jakarta.ws.rs.QueryParam;
import jakarta.ws.rs.core.MediaType;
import jakarta.ws.rs.core.Response;

@Path("/users")
@Produces(MediaType.APPLICATION_JSON)
public class UserResource {
    @GET
    public Response listUsers(@BeanParam UserSearch search, @HeaderParam("x-trace-id") String traceId) {
        return Response.ok(new UserDto("u_123", search.q())).header("X-Trace-ID", traceId).build();
    }

    @POST
    @Consumes(MediaType.APPLICATION_JSON)
    public Response createUser(CreateUserRequest request, @CookieParam("session") String session) {
        return Response.status(Response.Status.CREATED)
            .entity(new UserDto("u_456", request.name()))
            .header("X-Session", session)
            .build();
    }

    @Path("/{id}")
    @GET
    public UserDto getUser(@PathParam("id") String id) {
        return new UserDto(id, "Ada");
    }

    @Path("/{id}")
    @PUT
    @Consumes(MediaType.APPLICATION_FORM_URLENCODED)
    public Response updateUser(@PathParam("id") String id, @FormParam("name") String name) {
        return Response.ok(new UserDto(id, name)).build();
    }

    @Path("/{id}")
    @DELETE
    public Response deleteUser(@PathParam("id") String id) {
        return Response.noContent().build();
    }

    public record UserSearch(@QueryParam("q") String q, @QueryParam("limit") Integer limit) {
    }

    public record CreateUserRequest(String name, String email) {
    }

    public record UserDto(String id, String name) {
    }
}
