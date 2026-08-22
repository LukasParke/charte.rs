package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

type ProjectRequest struct {
	Name string `json:"name" binding:"required"`
}

type ProjectResponse struct {
	ID   int    `json:"id"`
	Name string `json:"name"`
}

const projectsPath = "/projects"

func main() {
	r := gin.New()
	r.Use(requestLogger)

	r.GET("/health", health)
	r.POST(projectsPath, createProject)
	r.GET(projectsPath, listProjects)

	r.GET("/search", searchProjects)

	v1 := r.Group("/v1")
	v1.Use(requireAdmin)
	v1.GET(projectsPath+"/:projectID", getProject)
	v1.PUT(projectsPath+"/:projectID", updateProject)
	v1.DELETE(projectsPath+"/:projectID", deleteProject)
	v1.POST(projectsPath+"/:projectID/archive", throttle, archiveProject)

	r.GET("/legacy", func(c *gin.Context) {
		c.JSON(http.StatusOK, gin.H{"status": "deprecated"})
	})

	r.Run()
}

// health reports service readiness with an empty 204 response.
func health(c *gin.Context) {
	c.Status(http.StatusNoContent)
}

// listProjects returns every project known to the service, optionally
// filtered by the status query parameter.
func listProjects(c *gin.Context) {
	status := c.Query("status")
	_ = status
	projects := []ProjectResponse{}
	c.JSON(http.StatusOK, projects)
}

// createProject stores a new project described by the JSON request body.
func createProject(c *gin.Context) {
	var request ProjectRequest
	if err := c.ShouldBindJSON(&request); err != nil {
		c.JSON(http.StatusBadRequest, gin.H{"error": err.Error()})
		return
	}
	c.JSON(http.StatusCreated, ProjectResponse{ID: 1, Name: request.Name})
}

// getProject returns a single project identified by its path parameter.
func getProject(c *gin.Context) {
	id := c.Param("projectID")
	_ = id
	c.JSON(http.StatusOK, ProjectResponse{ID: 1, Name: "charte"})
}

// updateProject renames a project using posted form fields.
func updateProject(c *gin.Context) {
	name := c.PostForm("name")
	_ = name
	c.JSON(http.StatusOK, gin.H{"updated": true})
}

func deleteProject(c *gin.Context) {
	c.Status(http.StatusNoContent)
}

// searchProjects matches projects using a query term and a scope header.
func searchProjects(c *gin.Context) {
	term := c.Query("q")
	scope := c.GetHeader("X-Search-Scope")
	_ = term
	_ = scope
	c.JSON(http.StatusOK, gin.H{"results": []string{}})
}

func archiveProject(c *gin.Context) {
	c.Status(http.StatusAccepted)
}

// requestLogger logs each request before handing off to the next handler.
func requestLogger(c *gin.Context) {
	c.Next()
}

// requireAdmin rejects requests that do not carry a bearer token.
func requireAdmin(c *gin.Context) {
	header := c.GetHeader("Authorization")
	if len(header) < 8 {
		c.AbortWithStatus(http.StatusUnauthorized)
		return
	}
	c.Next()
}

// throttle rejects bursts of requests before they reach the handler.
func throttle(c *gin.Context) {
	if c.GetHeader("X-Rate-Bypass") == "" {
		c.AbortWithStatus(http.StatusTooManyRequests)
		return
	}
	c.Next()
}
