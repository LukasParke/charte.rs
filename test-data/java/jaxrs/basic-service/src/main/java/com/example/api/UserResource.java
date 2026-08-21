package com.example.api;

import jakarta.ws.rs.BeanParam;
import jakarta.ws.rs.Consumes;
import jakarta.ws.rs.CookieParam;
import jakarta.ws.rs.DELETE;
import jakarta.ws.rs.DefaultValue;
import jakarta.ws.rs.Encoded;
import jakarta.ws.rs.FormParam;
import jakarta.ws.rs.GET;
import jakarta.ws.rs.HeaderParam;
import jakarta.ws.rs.POST;
import jakarta.ws.rs.PUT;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import jakarta.ws.rs.Produces;
import jakarta.ws.rs.QueryParam;
import jakarta.ws.rs.core.GenericEntity;
import jakarta.ws.rs.core.MediaType;
import jakarta.ws.rs.core.Response;
import java.util.List;

@Path("/users")
@Produces(MediaType.APPLICATION_JSON)
public class UserResource {

    /**
     * Lists users matching the search criteria.
     * The caller's trace identifier is echoed back as a response header.
     */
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

    /** Returns a single user by identifier. */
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

    // Non-literal @Path (constant reference): locked negative case for
    // CHARTE_RS_JAXRS_DYNAMIC_PATH; the route is skipped.
    private static final String STATS_PATH = "/stats";

    @Path(STATS_PATH)
    @GET
    public String stats() {
        return "{}";
    }

    @Path("/search")
    @GET
    public List<UserDto> searchUsers(
        @DefaultValue("ada") @QueryParam("name") String name,
        @DefaultValue("10") @QueryParam("limit") int limit) {
        return List.of();
    }

    // Declared GenericEntity<T> return type renders as T's schema.
    @Path("/export")
    @GET
    public GenericEntity<List<UserDto>> exportUsers() {
        return new GenericEntity<List<UserDto>>(List.of(new UserDto("u_1", "Ada"))){};
    }

    // GenericEntity returned from a Response-typed method: the wrapped
    // element's schema is recovered from the returned expression.
    @Path("/paged")
    @GET
    public Response pagedUsers() {
        return new GenericEntity<List<UserDto>>(List.of()){};
    }

    // GenericEntity handed to the Response builder as the entity.
    @Path("/archived")
    @GET
    public Response archivedUsers() {
        return Response.ok(new GenericEntity<List<UserDto>>(List.of()){}).build();
    }

    // @Deprecated / @Encoded have no dedicated renderer fields; both are
    // recorded in extraction-reason provenance.
    @Path("/legacy")
    @GET
    @Deprecated
    public UserDto legacyUser(@Encoded @QueryParam("format") String format) {
        return new UserDto("u_0", "Legacy");
    }

    public record UserSearch(
        @QueryParam("q") String q,
        @QueryParam("limit") Integer limit,
        @BeanParam Paging paging) {
    }

    // Nested @BeanParam inside a @BeanParam: expansion recurses.
    public record Paging(
        @DefaultValue("1") @QueryParam("page") int page,
        @BeanParam SortOrder sort) {
    }

    public record SortOrder(@QueryParam("sort") String sort) {
    }

    public record CreateUserRequest(String name, String email) {
    }

    public record UserDto(String id, String name) {
    }
}
