package com.example.api;

import org.springframework.context.annotation.Configuration;
import org.springframework.web.servlet.config.annotation.InterceptorRegistry;
import org.springframework.web.servlet.config.annotation.WebMvcConfigurer;

/**
 * Interceptor parity fixture: WebMvcConfigurer registrations become
 * middleware facts. AuditInterceptor is scoped to one literal path;
 * RateLimitInterceptor registers no path pattern and therefore applies to
 * every route.
 */
@Configuration
public class SecurityConfig implements WebMvcConfigurer {

    @Override
    public void addInterceptors(InterceptorRegistry registry) {
        registry.addInterceptor(new AuditInterceptor()).addPathPatterns("/admin/status");
        registry.addInterceptor(new RateLimitInterceptor());
    }
}
