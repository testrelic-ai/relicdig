# The shop's FastAPI backend in a container, for RelicDig's Docker example
# (relicdig.docker.yaml). requirements.txt includes coverage.py, which
# RelicDig's agent needs inside the image.
FROM python:3.12-slim AS app
WORKDIR /srv
COPY requirements.txt ./
RUN pip install --no-cache-dir -r requirements.txt
COPY app ./app
EXPOSE 8000
# One process, no reloader, listening on every interface inside the container.
CMD ["python", "-m", "uvicorn", "app.main:app", "--host", "0.0.0.0", "--port", "8000", "--workers", "1"]

# Only for RelicDig's own test of an image without coverage.py
# (relicdig.docker-nocov.yaml).
FROM app AS without-coverage
RUN pip uninstall -y coverage
