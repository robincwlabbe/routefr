# Sourced by the comparison scripts when OSRM_NATIVE is set: checks that
# the OSRM installed on the machine is the version of the Docker image
# ($IMAGE), and sets OSRM_PROFILES, the folder of its stock profiles, which
# the profiles of scripts/osrm read.
expected=${IMAGE##*:}
expected=${expected%%-*}
installed=$(osrm-extract --version 2> /dev/null || echo none)
if [[ $installed != "$expected" ]]; then
    echo "OSRM_NATIVE: osrm-extract is $installed, $expected expected (the image's)" >&2
    exit 1
fi
if [[ -z ${OSRM_PROFILES:-} ]]; then
    OSRM_PROFILES=$(brew --prefix osrm-backend 2> /dev/null)/share/osrm/profiles
fi
if [[ ! -f $OSRM_PROFILES/car.lua ]]; then
    echo "OSRM_NATIVE: no car.lua in $OSRM_PROFILES (set OSRM_PROFILES)" >&2
    exit 1
fi
export OSRM_PROFILES
