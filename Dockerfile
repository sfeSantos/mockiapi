# Build stage for frontend
FROM node:24-alpine AS frontend-builder
WORKDIR /app/frontend
COPY frontend/ ./
RUN npm ci
RUN npm run build

# Build stage for Rust backend
# On bookworm like the final stage, so the binary links against the glibc it will run on
FROM rust:1.100-bookworm AS backend-builder
WORKDIR /app
COPY . .
# The dashboard is compiled into the binary, so it has to be here before cargo runs
COPY --from=frontend-builder /app/frontend/dist ./frontend/dist
RUN cargo build --release
# Find the binary name from the Cargo.toml file
RUN BINARY_NAME=$(grep -m 1 "name" Cargo.toml | sed 's/.*"\(.*\)".*/\1/') && \
    echo "Binary name is $BINARY_NAME" && \
    cp /app/target/release/$BINARY_NAME /app/mockiapi

# Final stage
FROM debian:bookworm-slim
WORKDIR /app
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*

# Copy the compiled binary from the build stage. The dashboard is embedded in it.
COPY --from=backend-builder /app/mockiapi /app/mockiapi

# Expose the port the app runs on
EXPOSE 3001

# The server reads the port from here. Override it with -e PORT=... and publish the same port.
ENV PORT=3001

# Command to run the application
CMD ["/app/mockiapi"]