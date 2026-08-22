namespace BasicService.Controllers;

public record CreateUserRequest(string Name, string Email);
public record UpdateUserRequest(string Name);
