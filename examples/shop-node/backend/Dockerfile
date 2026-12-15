# The shop's Node backend in a container, for RelicDig's Docker example
# (relicdig.docker.yaml). The code is baked into the image; RelicDig checks
# that it matches the repo before the run.
FROM node:22-alpine
WORKDIR /app
COPY src ./src
# Listen on every interface inside the container, so Docker can publish the port.
ENV HOST=0.0.0.0
EXPOSE 4000
CMD ["node", "src/server.js"]
