package main

import (
	"net/http"

	"github.com/labstack/echo/v4"
)

type TaskRequest struct {
	Title string `json:"title" validate:"required"`
}

type TaskResponse struct {
	ID    int    `json:"id"`
	Title string `json:"title"`
}

func main() {
	e := echo.New()
	e.Use(requestLogger)

	e.GET("/health", health)
	e.POST("/tasks", createTask)
	e.GET("/tasks", listTasks)

	admin := e.Group("/admin", requireAdmin)
	admin.GET("/tasks/:taskID", getTask)
	admin.PUT("/tasks/:taskID", updateTask)
	admin.DELETE("/tasks/:taskID", deleteTask)

	e.GET("/legacy", func(c echo.Context) error {
		return c.JSON(http.StatusOK, map[string]string{"status": "deprecated"})
	})

	e.GET("/tasks/search", searchTasks)

	e.Start(":8080")
}

// health reports readiness with an empty 204 response.
func health(c echo.Context) error {
	return c.NoContent(http.StatusNoContent)
}

// listTasks lists tasks, optionally filtered by the status query parameter.
func listTasks(c echo.Context) error {
	status := c.QueryParam("status")
	_ = status
	tasks := []TaskResponse{}
	return c.JSON(http.StatusOK, tasks)
}

// createTask creates a task from the JSON request body.
func createTask(c echo.Context) error {
	var request TaskRequest
	if err := c.Bind(&request); err != nil {
		return echo.NewHTTPError(http.StatusBadRequest, "invalid body")
	}
	return c.JSON(http.StatusCreated, TaskResponse{ID: 1, Title: request.Title})
}

// getTask fetches a single task by its path parameter.
func getTask(c echo.Context) error {
	id := c.Param("taskID")
	_ = id
	return c.JSON(http.StatusOK, TaskResponse{ID: 1, Title: "charte"})
}

// updateTask renames a task using a form field.
func updateTask(c echo.Context) error {
	title := c.FormValue("title")
	_ = title
	return c.JSON(http.StatusOK, map[string]bool{"updated": true})
}

func deleteTask(c echo.Context) error {
	return c.NoContent(http.StatusNoContent)
}

// searchTasks matches tasks using an authorization-scoped query.
func searchTasks(c echo.Context) error {
	token := c.Request().Header.Get("Authorization")
	term := c.QueryParam("q")
	_ = token
	_ = term
	return c.JSON(http.StatusOK, map[string][]string{"results": {}})
}

// requestLogger logs each request before handing off to the next handler.
func requestLogger(next echo.HandlerFunc) echo.HandlerFunc {
	return func(c echo.Context) error {
		return next(c)
	}
}

// requireAdmin rejects requests without a bearer token.
func requireAdmin(next echo.HandlerFunc) echo.HandlerFunc {
	return func(c echo.Context) error {
		if c.Request().Header.Get("Authorization") == "" {
			return echo.NewHTTPError(http.StatusUnauthorized, "missing bearer token")
		}
		return next(c)
	}
}
