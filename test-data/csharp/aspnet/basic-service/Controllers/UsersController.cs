using Microsoft.AspNetCore.Mvc;

namespace BasicService.Controllers;

[ApiController]
[Route("api/[controller]")]
public class UsersController : ControllerBase
{
    [HttpGet]
    public IActionResult List([FromQuery] string search) =>
        Ok(new[] { $"user:{search}" });

    [HttpGet("{id:int}")]
    public IActionResult Get(int id, [FromHeader(Name = "X-Trace-Id")] string? traceId) =>
        Ok(new { id, traceId });

    [HttpPost]
    public IActionResult Create([FromBody] CreateUserRequest request) =>
        CreatedAtAction(nameof(Get), new { id = 42 }, request);

    [HttpPut("{id}")]
    public IActionResult Update(int id, [FromBody] UpdateUserRequest request) =>
        NoContent();

    [HttpPatch("{id}/status")]
    public IActionResult SetStatus(int id) =>
        BadRequest();

    [HttpDelete("{id}")]
    public IActionResult Delete([FromRoute] int id, [FromCookie] string session) =>
        NotFound();
}
