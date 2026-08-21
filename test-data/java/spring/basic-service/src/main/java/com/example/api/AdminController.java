package com.example.api;

import io.swagger.v3.oas.annotations.tags.Tag;
import io.swagger.v3.oas.annotations.tags.Tags;
import org.springframework.security.access.prepost.PreAuthorize;
import jakarta.annotation.security.RolesAllowed;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.security.access.annotation.Secured;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RestController;

/**
 * Tag and security parity fixture: springdoc class-level tags expand onto
 * every route; Spring security annotations record route constraints and,
 * for auth-ish expressions, a heuristic bearer security scheme.
 */
@Tag(name = "admin")
@Tags({@Tag(name = "audit"), @Tag(name = "ops")})
@RestController
@RequestMapping("/admin")
public class AdminController {

    /** Promotes a user to an administrative role. */
    @PreAuthorize("hasRole('ADMIN')")
    @GetMapping("/users/{id}/roles")
    public String grantRole(@PathVariable String id) {
        return id;
    }

    @Secured({"ROLE_ADMIN", "ROLE_AUDITOR"})
    @PostMapping("/users/{id}/lock")
    public String lockUser(@PathVariable String id) {
        return id;
    }

    @RolesAllowed("ADMIN")
    @DeleteMapping("/users/{id}")
    public String removeUser(@PathVariable String id) {
        return id;
    }

    /**
     * Negative case: an IP restriction is a constraint only — the expression
     * carries no admin/auth/role hint, so no SecurityFact is promoted.
     */
    @PreAuthorize("hasIpAddress('192.168.1.0/24')")
    @GetMapping("/status")
    public String status() {
        return "ok";
    }
}
