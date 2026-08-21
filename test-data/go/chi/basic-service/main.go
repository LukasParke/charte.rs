package main

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"strings"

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

	r.Use(requestLogger)
	r.Get("/health", health)
	r.Head("/health", health)
	r.Get("/status", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/plain")
		fmt.Fprintf(w, "status: ok")
	})
	r.Route("/projects", func(r chi.Router) {
		r.Get("/", listProjects)
		r.Post("/", createProject)
		r.Route("/{projectID}", func(r chi.Router) {
			r.Get("/", getProject)
			r.Delete("/", deleteProject)
		})
	})
	r.Group(func(api chi.Router) {
		api.Use(requireAdmin)
		api.Post("/echo", echo)
	})
	r.Group(func(secured chi.Router) {
		secured.Use(authMiddleware)
		secured.Get("/secure/ping", securePing)
	})
	r.MethodFunc("PATCH", "/projects/{projectID}", patchProject)
	r.Put("/projects/{projectID}", updateProject)
	r.Get("/legacy", legacyRedirect)

	admin := chi.NewRouter()
	admin.With(requireAdmin).Get("/metrics", metrics)
	r.Mount("/admin", admin)

	files := chi.NewRouter()
	files.Post("/{fileID}/content", uploadFile)
	r.Mount("/files", files)

	pages := fmt.Sprintf("/%s", "pages")
	r.Get(pages, notAnalyzed)
	http.ListenAndServe(":8080", r)
}

// health reports service readiness with an empty 204 response.
func health(w http.ResponseWriter, r *http.Request) {
	w.WriteHeader(http.StatusNoContent)
}

// listProjects returns every project known to the service, optionally
// filtered by the status query parameter.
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
	id := chi.URLParam(r, "projectID")
	_ = id
	r.ParseForm()
	description := r.FormValue("description")
	_ = description
	w.WriteHeader(http.StatusAccepted)
}

func updateProject(w http.ResponseWriter, r *http.Request) {
	var input ProjectRequest
	if err := json.NewDecoder(r.Body).Decode(&input); err != nil {
		http.Error(w, "invalid json", http.StatusBadRequest)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func metrics(w http.ResponseWriter, r *http.Request) {
	r.Header.Get("x-admin-token")
	w.Write([]byte("ok"))
}

func echo(w http.ResponseWriter, r *http.Request) {
	body, err := io.ReadAll(r.Body)
	if err != nil {
		http.Error(w, "read error", http.StatusInternalServerError)
		return
	}
	_ = body
	if err := json.NewEncoder(w).Encode(map[string]bool{"echoed": true}); err != nil {
		http.Error(w, "encode error", http.StatusInternalServerError)
		return
	}
}

func uploadFile(w http.ResponseWriter, r *http.Request) {
	fileID := chi.URLParam(r, "fileID")
	_ = fileID
	r.ParseMultipartForm(10 << 20)
	label := r.FormValue("label")
	_, _, err := r.FormFile("upload")
	if err != nil {
		http.Error(w, "upload failed", http.StatusBadRequest)
		return
	}
	_ = label
	w.WriteHeader(http.StatusCreated)
}

func legacyRedirect(w http.ResponseWriter, r *http.Request) {
	http.Redirect(w, r, "/health", http.StatusFound)
}

func notAnalyzed(w http.ResponseWriter, r *http.Request) {
	w.WriteHeader(http.StatusNotImplemented)
}

func requestLogger(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		next.ServeHTTP(w, r)
	})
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

func securePing(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "text/plain")
	fmt.Fprintf(w, "secure pong")
}

func authMiddleware(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		auth := r.Header.Get("Authorization")
		if !strings.HasPrefix(auth, "Bearer ") {
			http.Error(w, "missing bearer token", http.StatusUnauthorized)
			return
		}

		next.ServeHTTP(w, r)
	})
}
