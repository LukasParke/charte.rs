package main

import (
	"encoding/json"
	"fmt"
	"net/http"

	"github.com/gorilla/mux"
)

type JobResponse struct {
	ID string `json:"id"`
}

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/jobs", createJob).Methods("POST")
	r.HandleFunc("/jobs/{id}", getJob).Methods("GET")
	r.HandleFunc("/jobs/{id}", deleteJob).Methods("DELETE")
	r.HandleFunc("/login", redirectToLogin).Methods("GET")
	http.ListenAndServe(":8080", r)
}

func createJob(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("X-Job-System", "fixture")
	w.WriteHeader(http.StatusAccepted)
	w.Write([]byte(`{"status":"queued"}`))
}

func getJob(w http.ResponseWriter, r *http.Request) {
	id := mux.Vars(r)["id"]
	if id == "" {
		http.Error(w, "missing id", http.StatusBadRequest)
		return
	}
	json.NewEncoder(w).Encode(JobResponse{ID: id})
}

func deleteJob(w http.ResponseWriter, r *http.Request) {
	w.WriteHeader(http.StatusNoContent)
}

func redirectToLogin(w http.ResponseWriter, r *http.Request) {
	fmt.Fprintf(w, "redirect")
	http.Redirect(w, r, "/login", http.StatusFound)
}
