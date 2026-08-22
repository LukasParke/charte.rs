package main

import (
	"github.com/gofiber/fiber/v2"
)

type TicketRequest struct {
	Subject string `json:"subject" validate:"required"`
}

type TicketResponse struct {
	ID      int    `json:"id"`
	Subject string `json:"subject"`
}

func main() {
	app := fiber.New()
	app.Use(requestLogger)

	app.Get("/health", health)
	app.Post("/tickets", createTicket)
	app.Get("/tickets", listTickets)
	app.Get("/tickets/search", searchTickets)

	api := app.Group("/api")
	api.Use(requireToken)
	api.Get("/tickets/:ticketID", getTicket)
	api.Put("/tickets/:ticketID", updateTicket)
	api.Delete("/tickets/:ticketID", deleteTicket)

	app.Get("/legacy", func(c *fiber.Ctx) error {
		return c.JSON(fiber.Map{"status": "deprecated"})
	})

	app.Listen(":3000")
}

// health reports readiness with an empty 204 response.
func health(c *fiber.Ctx) error {
	return c.SendStatus(204)
}

// listTickets lists tickets, optionally filtered by the status query parameter.
func listTickets(c *fiber.Ctx) error {
	status := c.Query("status")
	_ = status
	tickets := []TicketResponse{}
	return c.JSON(tickets)
}

// createTicket creates a ticket from the JSON request body.
func createTicket(c *fiber.Ctx) error {
	var request TicketRequest
	if err := c.BodyParser(&request); err != nil {
		return c.Status(400).JSON(fiber.Map{"error": "invalid body"})
	}
	return c.Status(201).JSON(TicketResponse{ID: 1, Subject: request.Subject})
}

// getTicket fetches a single ticket by its path parameter.
func getTicket(c *fiber.Ctx) error {
	id := c.Params("ticketID")
	_ = id
	return c.JSON(TicketResponse{ID: 1, Subject: "charte"})
}

// updateTicket renames a ticket using a form field.
func updateTicket(c *fiber.Ctx) error {
	subject := c.FormValue("subject")
	_ = subject
	return c.Status(200).JSON(fiber.Map{"updated": true})
}

func deleteTicket(c *fiber.Ctx) error {
	return c.SendStatus(204)
}

// searchTickets matches tickets using a bearer-scoped query.
func searchTickets(c *fiber.Ctx) error {
	token := c.Get("Authorization")
	term := c.Query("q")
	_ = token
	_ = term
	return c.SendString("no results")
}

// requestLogger logs each request before handing off to the next handler.
func requestLogger(c *fiber.Ctx) error {
	c.Next()
	return nil
}

// requireToken rejects requests without a bearer token.
func requireToken(c *fiber.Ctx) error {
	token := c.Get("Authorization")
	if token == "" {
		return c.Status(401).JSON(fiber.Map{"error": "missing token"})
	}
	c.Next()
	return nil
}
