export interface Address {
  street: string;
  city: string;
}

export interface User {
  id: string;
  name: string;
  age?: number;
  address: Address;
  tags: string[];
}

export interface ReportDraft {
  title: string;
  reviewer: Address;
}

export type UserRecord = {
  id: string;
  score: number | null;
};
