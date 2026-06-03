package models

import "charte.rs/muxmoduleresolution/internal/database"

type CreateAccountRequest struct {
	Email     string          `json:"email"`
	AppConfig Config          `json:"appConfig"`
	DbConfig  database.Config `json:"dbConfig"`
}

type AccountResponse struct {
	ID    string `json:"id"`
	Email string `json:"email"`
}

type Config struct {
	Mode string `json:"mode"`
}
