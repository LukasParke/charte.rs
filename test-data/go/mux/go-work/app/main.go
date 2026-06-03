package main

import (
	"encoding/json"
	"net/http"

	"example.com/cheart/workmodels"
	"github.com/gorilla/mux"
)

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/teams", createTeam).Methods("POST")
	http.ListenAndServe(":8080", r)
}

func createTeam(w http.ResponseWriter, r *http.Request) {
	var input workmodels.CreateTeamRequest
	json.NewDecoder(r.Body).Decode(&input)
	w.WriteHeader(http.StatusCreated)
	json.NewEncoder(w).Encode(workmodels.TeamResponse{ID: "team_123", Name: input.Name})
}
