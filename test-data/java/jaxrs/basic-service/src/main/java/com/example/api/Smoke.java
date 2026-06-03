package com.example.api;

import jakarta.ws.rs.core.Response;

public class Smoke {
    public static void main(String[] args) {
        UserResource resource = new UserResource();
        Response created = resource.createUser(new UserResource.CreateUserRequest("Ada", "ada@example.com"), "session");
        UserResource.UserDto user = resource.getUser("u_123");

        if (created.getStatus() != 201 || !"u_123".equals(user.id())) {
            throw new IllegalStateException("JAX-RS fixture smoke check failed");
        }

        System.out.println("jaxrs fixture ok");
    }
}
