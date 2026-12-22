-- OSRM car profile aligned with routefr: the stock turn model (turn and
-- U-turn penalties, turn restrictions), fastest route by duration (no
-- "routability" weighting), and the routefr access rules (restricted
-- values such as private are closed, destination is open; a ferry needs
-- an explicit motorcar or motor_vehicle permission). Like for like with
-- routefr: what remains between the two comes from the data handling and
-- from how turn angles are measured.
-- The stock profiles are in /opt in the Docker image; elsewhere (OSRM
-- installed on the machine) OSRM_PROFILES names their folder.
local stock = os.getenv('OSRM_PROFILES') or '/opt'
package.path = stock .. '/?.lua;' .. package.path
local car = dofile(stock .. '/car.lua')
local stock_setup = car.setup
local stock_process_way = car.process_way

car.setup = function()
  local profile = stock_setup()
  profile.properties.weight_name = 'duration'
  profile.restricted_access_tag_list = Set {}
  profile.access_tag_blacklist['destination'] = nil
  profile.access_tag_whitelist['destination'] = true
  profile.access_tag_blacklist['unknown'] = true
  return profile
end

-- The stock profile takes every ferry not closed to cars, most of them
-- passenger boats.
car.process_way = function(profile, way, result, relations)
  local route = way:get_value_by_key('route')
  if route == 'ferry' or route == 'shuttle_train' then
    local access = way:get_value_by_key('motorcar') or way:get_value_by_key('motor_vehicle')
    if not access or not profile.access_tag_whitelist[access] then
      return
    end
  end
  return stock_process_way(profile, way, result, relations)
end

return car
