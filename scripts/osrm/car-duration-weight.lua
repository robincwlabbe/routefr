-- OSRM car profile choosing the fastest route by duration instead of the
-- stock "routability" weight (which also penalizes service roads, side
-- roads, ...). Turn penalties and turn restrictions are kept. Compared with
-- the stock profile, it measures the effect of that weighting alone.
-- The stock profiles are in /opt in the Docker image; elsewhere (OSRM
-- installed on the machine) OSRM_PROFILES names their folder.
local stock = os.getenv('OSRM_PROFILES') or '/opt'
package.path = stock .. '/?.lua;' .. package.path
local car = dofile(stock .. '/car.lua')
local stock_setup = car.setup

car.setup = function()
  local profile = stock_setup()
  profile.properties.weight_name = 'duration'
  return profile
end

return car
