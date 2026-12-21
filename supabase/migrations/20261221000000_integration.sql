-- Tables, policies and functions that the integration tests use.

-- Per-user rows: row level security lets each user see only their own.
create table public.todos (
  id bigint generated always as identity primary key,
  title text not null,
  done boolean not null default false,
  owner uuid references auth.users (id) on delete cascade default auth.uid(),
  tags text[] not null default '{}',
  created_at timestamptz not null default now()
);

alter table public.todos enable row level security;

create policy "users read their todos" on public.todos
  for select to authenticated using (owner = (select auth.uid()));
create policy "users add their todos" on public.todos
  for insert to authenticated with check (owner = (select auth.uid()));
create policy "users change their todos" on public.todos
  for update to authenticated using (owner = (select auth.uid()));
create policy "users delete their todos" on public.todos
  for delete to authenticated using (owner = (select auth.uid()));

-- Open rows, for tests that don't sign in.
create table public.notes (
  id bigint generated always as identity primary key,
  body text not null,
  score int not null default 0,
  meta jsonb
);

alter table public.notes enable row level security;

create policy "anyone uses notes" on public.notes
  for all to anon, authenticated using (true) with check (true);

create function public.add_numbers(a int, b int) returns int
  language sql immutable as $$ select a + b $$;

-- Realtime: send changes to todos and notes, with old rows on update/delete.
alter publication supabase_realtime add table public.todos, public.notes;
alter table public.todos replica identity full;
alter table public.notes replica identity full;

-- A second exposed schema, for the schema-selection tests.
create schema api;
grant usage on schema api to anon, authenticated, service_role;
create table api.versions (id int primary key, name text not null);
alter table api.versions enable row level security;
create policy "anyone reads versions" on api.versions for select to anon, authenticated using (true);
grant select on api.versions to anon, authenticated;
grant all on api.versions to service_role;
insert into api.versions (id, name) values (1, 'one'), (2, 'two');
