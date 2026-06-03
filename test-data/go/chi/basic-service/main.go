package main

import (
	"encoding/json"
	"net/http"

	"github.com/go-chi/chi/v5"
)

type ProjectRequest struct {
	Name string `json:"name"`
}

type ProjectResponse struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

func main() {
	r := chi.NewRouter()

	r.Get("/health", health)
	r.Route("/projects", func(r chi.Router) {
		r.Get("/", listProjects)
		r.Post("/", createProject)
		r.Route("/{projectID}", func(r chi.Router) {
			r.Get("/", getProject)
			r.Delete("/", deleteProject)
		})
	})

	admin := chi.NewRouter()
	admin.With(requireAdmin).Get("/metrics", metrics)
	r.Mount("/admin", admin)
	r.MethodFunc("PATCH", "/projects/{projectID}", patchProject)

	http.ListenAndServe(":8080", r)
}

func health(w http.ResponseWriter, r *http.Request) {
	w.WriteHeader(http.StatusNoContent)
}

func listProjects(w http.ResponseWriter, r *http.Request) {
	status := r.URL.Query().Get("status")
	w.Header().Set("Content-Type", "application/json")
	json.NewEncoder(w).Encode([]ProjectResponse{{ID: "p_123", Name: status}})
}

func createProject(w http.ResponseWriter, r *http.Request) {
	var input ProjectRequest
	if err := json.NewDecoder(r.Body).Decode(&input); err != nil {
		http.Error(w, "invalid json", http.StatusBadRequest)
		return
	}

	w.WriteHeader(http.StatusCreated)
	json.NewEncoder(w).Encode(ProjectResponse{ID: "p_456", Name: input.Name})
}

func getProject(w http.ResponseWriter, r *http.Request) {
	id := chi.URLParam(r, "projectID")
	w.Header().Add("X-Project-ID", id)
	json.NewEncoder(w).Encode(ProjectResponse{ID: id, Name: "Apollo"})
}

func deleteProject(w http.ResponseWriter, r *http.Request) {
	chi.URLParam(r, "projectID")
	w.WriteHeader(http.StatusNoContent)
}

func patchProject(w http.ResponseWriter, r *http.Request) {
	chi.URLParam(r, "projectID")
	r.ParseForm()
	w.WriteHeader(http.StatusAccepted)
}

func metrics(w http.ResponseWriter, r *http.Request) {
	r.Header.Get("x-admin-token")
	w.Write([]byte("ok"))
}

func requireAdmin(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if _, err := r.Cookie("admin_session"); err != nil {
			http.Error(w, "missing admin session", http.StatusUnauthorized)
			return
		}

		next.ServeHTTP(w, r)
	})
}
