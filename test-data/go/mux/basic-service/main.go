package main

import (
	"encoding/json"
	"fmt"
	"net/http"

	"github.com/gorilla/mux"
)

type CreateUserRequest struct {
	Name  string `json:"name"`
	Email string `json:"email"`
}

type UserResponse struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

func main() {
	r := mux.NewRouter()

	r.HandleFunc("/users", listUsers).Methods("GET")
	r.HandleFunc("/users", createUser).Methods("POST")
	r.Methods("GET").Path("/users/{id}").HandlerFunc(getUser)
	r.Path("/users/{id}").Methods("DELETE").HandlerFunc(deleteUser)

	api := r.PathPrefix("/api/v1").Subrouter()
	api.HandleFunc("/reports/{report_id}", getReport).Methods("GET")
	api.NewRoute().Path("/exports").Methods("POST").HandlerFunc(createExport)

	r.PathPrefix("/static/").Handler(http.FileServer(http.Dir("./public")))
	r.Host("{tenant}.example.com").Path("/tenant-users").HandlerFunc(listUsers)

	http.ListenAndServe(":8080", r)
}

func listUsers(w http.ResponseWriter, r *http.Request) {
	limit := r.URL.Query().Get("limit")
	w.Header().Set("Content-Type", "application/json")
	json.NewEncoder(w).Encode([]UserResponse{{ID: "u_123", Name: fmt.Sprintf("limit=%s", limit)}})
}

// createUser registers a new user account and returns the created record.
func createUser(w http.ResponseWriter, r *http.Request) {
	var input CreateUserRequest
	if err := json.NewDecoder(r.Body).Decode(&input); err != nil {
		http.Error(w, "invalid json", http.StatusBadRequest)
		return
	}

	w.Header().Set("X-Created-By", "mux-fixture")
	w.WriteHeader(http.StatusCreated)
	json.NewEncoder(w).Encode(UserResponse{ID: "u_456", Name: input.Name})
}

// getUser fetches a single user by its route identifier and echoes back the
// x-trace-id request header for distributed tracing.
func getUser(w http.ResponseWriter, r *http.Request) {
	id := mux.Vars(r)["id"]
	traceID := r.Header.Get("x-trace-id")
	w.Header().Set("X-Trace-ID", traceID)
	json.NewEncoder(w).Encode(UserResponse{ID: id, Name: "Ada"})
}

func deleteUser(w http.ResponseWriter, r *http.Request) {
	_ = mux.Vars(r)["id"]
	w.WriteHeader(http.StatusNoContent)
}

// getReport renders a plain-text summary for one report.
func getReport(w http.ResponseWriter, r *http.Request) {
	reportID := mux.Vars(r)["report_id"]
	fmt.Fprintf(w, "report %s", reportID)
}

func createExport(w http.ResponseWriter, r *http.Request) {
	cookie, _ := r.Cookie("session")
	if cookie == nil {
		http.Redirect(w, r, "/login", http.StatusFound)
		return
	}

	w.WriteHeader(http.StatusAccepted)
	w.Write([]byte(`{"status":"queued"}`))
}
