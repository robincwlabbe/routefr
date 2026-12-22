-- OSRM car profile brought as close as possible to the routefr car profile:
-- fastest route by duration (no "routability" weighting), no turn
-- restrictions, no turn or U-turn penalties, and the routefr access rules
-- (restricted values such as private are closed, destination is open).
-- Obstacle penalties (traffic signals, stops, gates) are kept: routefr has
-- them too. What remains between the two comes from data handling.
-- The stock profiles are in /opt in the Docker image; elsewhere (OSRM
-- installed on the machine) OSRM_PROFILES names their folder.
local stock = os.getenv('OSRM_PROFILES') or '/opt'
package.path = stock .. '/?.lua;' .. package.path
local car = dofile(stock .. '/car.lua')
local stock_setup = car.setup

car.setup = function()
  local profile = stock_setup()
  profile.properties.weight_name = 'duration'
  profile.properties.use_turn_restrictions = false
  profile.properties.u_turn_penalty = 0
  profile.turn_penalty = 0
  profile.oncoming_turn_penalty = 0
  profile.restricted_access_tag_list = Set {}
  profile.access_tag_blacklist['destination'] = nil
  profile.access_tag_whitelist['destination'] = true
  profile.access_tag_blacklist['unknown'] = true
  return profile
end

return car
